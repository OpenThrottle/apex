use ot_client::{
    BrowserCaptured, BrowserKeyKind, BrowserMouseButton, BrowserMouseKind, BrowserPickAction,
    BrowserPicked, BrowserRecording, BrowserRecordingStarted,
};

use super::*;

const PANE: BrowserViewport = BrowserViewport {
    width: 800.0,
    height: 600.0,
    scale: 2.0,
    mobile: false,
    color_scheme: None,
};

fn tab(chat_id: ChatId, url: &str, selected: bool) -> BrowserTab {
    BrowserTab {
        id: BrowserTabId::new_v7(),
        chat_id,
        url: url.to_owned(),
        title: String::new(),
        selected,
        live: None,
    }
}

fn input(model: &mut BrowserPaneModel, input: BrowserPaneInput) -> Vec<BrowserPaneCommand> {
    model.update(BrowserPaneEvent::Input(input))
}

fn tabs(
    model: &mut BrowserPaneModel,
    chat_id: ChatId,
    tabs: &[BrowserTab],
) -> Vec<BrowserPaneCommand> {
    model.update(BrowserPaneEvent::Tabs(BrowserTabs {
        chat_id,
        tabs: tabs.to_vec(),
    }))
}

/// A shown pane of a thread with `a` and `b` open, `a` selected and streaming as generation 1.
fn shown() -> (BrowserPaneModel, ChatId, BrowserTab, BrowserTab) {
    let chat = ChatId::new_v7();
    let mut model = BrowserPaneModel::new(Some(chat));
    let (a, b) = (
        tab(chat, "https://a.example/", true),
        tab(chat, "https://b.example/", false),
    );
    assert_eq!(
        input(&mut model, BrowserPaneInput::Show { viewport: PANE }),
        vec![BrowserPaneCommand::SubscribeTabs { chat_id: chat }]
    );
    assert_eq!(
        tabs(&mut model, chat, &[a.clone(), b.clone()]),
        vec![BrowserPaneCommand::Stream {
            tab_id: a.id,
            generation: 1,
            viewport: PANE,
        }]
    );
    (model, chat, a, b)
}

#[test]
fn bare_hosts_get_https_local_ones_http_and_other_schemes_are_refused() {
    let cases = [
        ("example.com", Ok("https://example.com")),
        ("  example.com/a?b=c  ", Ok("https://example.com/a?b=c")),
        ("https://example.com", Ok("https://example.com")),
        ("HTTP://Example.com/x", Ok("HTTP://Example.com/x")),
        ("http://localhost:3000", Ok("http://localhost:3000")),
        ("localhost:3000/app", Ok("http://localhost:3000/app")),
        ("localhost", Ok("http://localhost")),
        ("app.localhost:5173", Ok("http://app.localhost:5173")),
        ("127.0.0.1:8080", Ok("http://127.0.0.1:8080")),
        ("[::1]:4000", Ok("http://[::1]:4000")),
        ("example.com:8443", Ok("https://example.com:8443")),
        ("user@example.com", Ok("https://user@example.com")),
        ("", Err("Type an address")),
        ("   ", Err("Type an address")),
        (
            "two words",
            Err("Not an address: type one such as example.com"),
        ),
        (
            "intranet",
            Err("Not an address: type one such as example.com"),
        ),
        (
            "file:///etc/passwd",
            Err("Only http and https addresses open here"),
        ),
        (
            "ftp://example.com",
            Err("Only http and https addresses open here"),
        ),
        (
            "javascript:alert(1)",
            Err("Only http and https addresses open here"),
        ),
        (
            "about:blank",
            Err("Only http and https addresses open here"),
        ),
        (
            "mailto:a@example.com",
            Err("Only http and https addresses open here"),
        ),
        ("https://", Err("The address has no host")),
    ];
    for (text, expected) in cases {
        assert_eq!(
            normalize_address(text),
            expected.map(str::to_owned).map_err(str::to_owned),
            "{text:?}"
        );
    }
}

#[test]
fn showing_follows_the_tabs_and_streams_the_selected_one_and_hiding_stops_both() {
    let (mut model, chat, a, _) = shown();
    assert!(model.visible());
    let view = model.view();
    assert_eq!(view.selected, Some(a.id.to_string()));
    assert_eq!(view.address, "https://a.example/");
    assert!(view.loading, "waiting for the first frame");
    assert_eq!(
        view.tabs
            .iter()
            .map(|t| t.title.as_str())
            .collect::<Vec<_>>(),
        ["a.example", "b.example"]
    );

    assert_eq!(
        input(&mut model, BrowserPaneInput::Hide),
        vec![
            BrowserPaneCommand::Unstream,
            BrowserPaneCommand::UnsubscribeTabs
        ]
    );
    assert!(!model.visible());
    assert!(input(&mut model, BrowserPaneInput::Hide).is_empty());
    // A list that arrives while hidden starts nothing.
    assert!(tabs(&mut model, chat, std::slice::from_ref(&a)).is_empty());

    // Shown again: the list is followed again and the stream starts again, as a new generation.
    assert_eq!(
        input(&mut model, BrowserPaneInput::Show { viewport: PANE }),
        vec![
            BrowserPaneCommand::SubscribeTabs { chat_id: chat },
            BrowserPaneCommand::Stream {
                tab_id: a.id,
                generation: 2,
                viewport: PANE,
            },
        ]
    );
    // An item of the old stream is dropped.
    model.update(BrowserPaneEvent::Stream {
        generation: 1,
        item: BrowserTabStream::Frame {
            data: "old".to_owned(),
            page_width: 1.0,
            page_height: 1.0,
            timestamp: None,
        },
    });
    assert!(model.view().frame.is_none());
}

#[test]
fn a_thread_not_started_has_no_tabs_to_follow() {
    let mut model = BrowserPaneModel::new(None);
    assert!(input(&mut model, BrowserPaneInput::Show { viewport: PANE }).is_empty());
    assert!(input(&mut model, BrowserPaneInput::NewTab).is_empty());
    assert!(model.view().empty_message.is_none());
    assert!(input(&mut model, BrowserPaneInput::Hide).is_empty());
}

#[test]
fn the_stream_brings_state_and_frames_and_resizes_follow_the_pane() {
    let (mut model, _, a, _) = shown();
    // Resized before the stream attached: sent once it has.
    let wide = BrowserViewport {
        width: 1000.0,
        ..PANE
    };
    assert!(input(&mut model, BrowserPaneInput::Resize { viewport: wide }).is_empty());
    assert_eq!(
        model.update(BrowserPaneEvent::Stream {
            generation: 1,
            item: BrowserTabStream::Attached { viewer: 7 },
        }),
        vec![BrowserPaneCommand::Resize {
            tab_id: a.id,
            viewer: 7,
            viewport: wide,
        }]
    );
    assert!(input(&mut model, BrowserPaneInput::Resize { viewport: wide }).is_empty());
    assert_eq!(
        input(&mut model, BrowserPaneInput::Show { viewport: PANE }),
        vec![BrowserPaneCommand::Resize {
            tab_id: a.id,
            viewer: 7,
            viewport: PANE,
        }],
        "showing a shown pane at another size resizes it"
    );

    model.update(BrowserPaneEvent::Stream {
        generation: 1,
        item: BrowserTabStream::State {
            url: "https://a.example/next".to_owned(),
            title: "Next".to_owned(),
            live: BrowserTabLive {
                loading: true,
                can_go_back: true,
                ..BrowserTabLive::default()
            },
        },
    });
    model.update(BrowserPaneEvent::Stream {
        generation: 1,
        item: BrowserTabStream::Frame {
            data: "AA==".to_owned(),
            page_width: 800.0,
            page_height: 600.0,
            timestamp: Some(1.0),
        },
    });
    let view = model.view();
    assert_eq!(view.address, "https://a.example/next");
    assert_eq!(view.tabs[0].title, "Next");
    assert!(view.loading && view.can_stop && view.tabs[0].loading);
    assert!(view.can_go_back && !view.can_go_forward);
    assert_eq!(view.frame.as_ref().map(|f| f.data.as_str()), Some("AA=="));

    assert_eq!(
        input(&mut model, BrowserPaneInput::Back),
        vec![BrowserPaneCommand::Back { tab_id: a.id }]
    );
    assert_eq!(
        input(&mut model, BrowserPaneInput::Stop),
        vec![BrowserPaneCommand::Stop { tab_id: a.id }]
    );
}

#[test]
fn input_in_pane_points_goes_to_the_attached_stream_with_the_panes_viewport() {
    let (mut model, _, a, _) = shown();
    let click = BrowserInput::Mouse {
        event: BrowserMouseKind::Press,
        x: 10.0,
        y: 20.0,
        button: BrowserMouseButton::Left,
        click_count: 1,
        modifiers: 0,
    };
    assert!(
        input(
            &mut model,
            BrowserPaneInput::Page {
                input: click.clone()
            }
        )
        .is_empty(),
        "not attached yet: the tab may not be open in the browser"
    );
    model.update(BrowserPaneEvent::Stream {
        generation: 1,
        item: BrowserTabStream::Attached { viewer: 1 },
    });
    assert_eq!(
        input(
            &mut model,
            BrowserPaneInput::Page {
                input: click.clone()
            }
        ),
        vec![BrowserPaneCommand::Input {
            tab_id: a.id,
            viewport: PANE,
            input: click.clone(),
        }]
    );
    input(&mut model, BrowserPaneInput::Hide);
    assert!(input(&mut model, BrowserPaneInput::Page { input: click }).is_empty());
}

#[test]
fn the_address_bar_navigates_the_selected_tab_or_opens_a_new_one() {
    let (mut model, chat, a, _) = shown();
    input(
        &mut model,
        BrowserPaneInput::SetAddress {
            text: "ftp://x".to_owned(),
        },
    );
    assert!(input(&mut model, BrowserPaneInput::CommitAddress).is_empty());
    assert_eq!(
        model.view().address_error.as_deref(),
        Some("Only http and https addresses open here")
    );
    assert_eq!(
        model.view().address,
        "ftp://x",
        "the typed text stays to fix"
    );

    input(
        &mut model,
        BrowserPaneInput::SetAddress {
            text: "docs.rs".to_owned(),
        },
    );
    assert!(model.view().address_error.is_none());
    assert_eq!(
        input(&mut model, BrowserPaneInput::CommitAddress),
        vec![BrowserPaneCommand::Navigate {
            tab_id: a.id,
            url: "https://docs.rs".to_owned(),
        }]
    );
    assert_eq!(model.view().address, "https://docs.rs");

    // Esc puts the page's address back.
    input(
        &mut model,
        BrowserPaneInput::SetAddress {
            text: "half".to_owned(),
        },
    );
    input(&mut model, BrowserPaneInput::CancelAddress);
    assert_eq!(model.view().address, "https://docs.rs");

    // ⌘L focuses the bar; ⌘T empties and focuses it, and the address opens a new tab.
    let focus = model.view().focus_address;
    input(&mut model, BrowserPaneInput::FocusAddress);
    assert_eq!(model.view().focus_address, focus + 1);
    input(&mut model, BrowserPaneInput::NewTab);
    let view = model.view();
    assert_eq!((view.address.as_str(), view.focus_address), ("", focus + 2));
    input(
        &mut model,
        BrowserPaneInput::SetAddress {
            text: "localhost:3000".to_owned(),
        },
    );
    assert_eq!(
        input(&mut model, BrowserPaneInput::CommitAddress),
        vec![BrowserPaneCommand::Open {
            chat_id: chat,
            url: "http://localhost:3000".to_owned(),
        }]
    );
}

#[test]
fn a_thread_without_tabs_opens_its_first_from_the_address_bar() {
    let chat = ChatId::new_v7();
    let mut model = BrowserPaneModel::new(Some(chat));
    input(&mut model, BrowserPaneInput::Show { viewport: PANE });
    assert!(tabs(&mut model, chat, &[]).is_empty());
    assert!(model.view().empty_message.is_some());
    input(
        &mut model,
        BrowserPaneInput::SetAddress {
            text: "example.com".to_owned(),
        },
    );
    assert_eq!(
        input(&mut model, BrowserPaneInput::CommitAddress),
        vec![BrowserPaneCommand::Open {
            chat_id: chat,
            url: "https://example.com".to_owned(),
        }]
    );
    // The new tab shows and streams as soon as it is opened.
    let opened = tab(chat, "https://example.com", true);
    assert_eq!(
        model.update(BrowserPaneEvent::TabOpened(opened.clone())),
        vec![BrowserPaneCommand::Stream {
            tab_id: opened.id,
            generation: 1,
            viewport: PANE,
        }]
    );
    let view = model.view();
    assert_eq!(view.selected, Some(opened.id.to_string()));
    assert!(view.empty_message.is_none());
    // Another thread's list is not this one's.
    assert!(tabs(&mut model, ChatId::new_v7(), &[]).is_empty());
    assert_eq!(model.view().tabs.len(), 1);
}

#[test]
fn opening_a_url_makes_a_new_tab_and_a_bad_one_says_why() {
    let (mut model, chat, _, _) = shown();
    assert_eq!(
        input(
            &mut model,
            BrowserPaneInput::OpenUrl {
                url: "http://127.0.0.1:5173/".to_owned(),
            },
        ),
        vec![BrowserPaneCommand::Open {
            chat_id: chat,
            url: "http://127.0.0.1:5173/".to_owned(),
        }]
    );
    assert!(
        input(
            &mut model,
            BrowserPaneInput::OpenUrl {
                url: "file:///tmp/x".to_owned(),
            },
        )
        .is_empty()
    );
    assert_eq!(
        model.view().error.as_deref(),
        Some("Only http and https addresses open here")
    );
    input(&mut model, BrowserPaneInput::DismissError);
    assert!(model.view().error.is_none());
}

#[test]
fn selecting_a_tab_switches_the_stream_and_closing_selects_the_next() {
    let (mut model, chat, a, b) = shown();
    model.update(BrowserPaneEvent::Stream {
        generation: 1,
        item: BrowserTabStream::Frame {
            data: "A".to_owned(),
            page_width: 1.0,
            page_height: 1.0,
            timestamp: None,
        },
    });
    assert!(
        input(
            &mut model,
            BrowserPaneInput::SelectTab {
                tab_id: a.id.to_string()
            }
        )
        .is_empty()
    );
    assert_eq!(
        input(
            &mut model,
            BrowserPaneInput::SelectTab {
                tab_id: b.id.to_string()
            }
        ),
        vec![
            BrowserPaneCommand::Select { tab_id: b.id },
            BrowserPaneCommand::Stream {
                tab_id: b.id,
                generation: 2,
                viewport: PANE,
            },
        ]
    );
    let view = model.view();
    assert_eq!(view.selected, Some(b.id.to_string()));
    assert_eq!(view.address, "https://b.example/");
    assert!(view.frame.is_none(), "a's frame is not b's page");
    // The daemon's list agreeing changes nothing.
    let mut agreed = [a.clone(), b.clone()];
    agreed[0].selected = false;
    agreed[1].selected = true;
    assert!(tabs(&mut model, chat, &agreed).is_empty());
    // An unknown tab is ignored.
    assert!(
        input(
            &mut model,
            BrowserPaneInput::SelectTab {
                tab_id: BrowserTabId::new_v7().to_string()
            }
        )
        .is_empty()
    );

    // Closing the selected last tab selects the one before.
    assert_eq!(
        input(
            &mut model,
            BrowserPaneInput::CloseTab {
                tab_id: b.id.to_string()
            }
        ),
        vec![
            BrowserPaneCommand::Close { tab_id: b.id },
            BrowserPaneCommand::Stream {
                tab_id: a.id,
                generation: 3,
                viewport: PANE,
            },
        ]
    );
    assert_eq!(model.view().selected, Some(a.id.to_string()));
    // Closing the only one stops the stream.
    assert_eq!(
        input(
            &mut model,
            BrowserPaneInput::CloseTab {
                tab_id: a.id.to_string()
            }
        ),
        vec![
            BrowserPaneCommand::Close { tab_id: a.id },
            BrowserPaneCommand::Unstream,
        ]
    );
    let view = model.view();
    assert!(view.tabs.is_empty() && view.selected.is_none() && view.address.is_empty());
    assert!(!view.loading);
}

#[test]
fn closing_a_tab_in_the_middle_selects_the_next_one() {
    let chat = ChatId::new_v7();
    let mut model = BrowserPaneModel::new(Some(chat));
    let (a, b, c) = (
        tab(chat, "https://a.example/", false),
        tab(chat, "https://b.example/", true),
        tab(chat, "https://c.example/", false),
    );
    tabs(&mut model, chat, &[a, b.clone(), c.clone()]);
    // Hidden: the close is sent, nothing streams.
    assert_eq!(
        input(
            &mut model,
            BrowserPaneInput::CloseTab {
                tab_id: b.id.to_string()
            }
        ),
        vec![BrowserPaneCommand::Close { tab_id: b.id }]
    );
    assert_eq!(model.view().selected, Some(c.id.to_string()));
}

#[test]
fn a_bot_check_offers_the_sign_in_window_and_clears_when_the_page_moves_on() {
    let (mut model, _, _, _) = shown();
    let state = |bot_check| BrowserTabStream::State {
        url: "https://a.example/".to_owned(),
        title: "Just a moment...".to_owned(),
        live: BrowserTabLive {
            bot_check,
            ..BrowserTabLive::default()
        },
    };
    model.update(BrowserPaneEvent::Stream {
        generation: 1,
        item: state(true),
    });
    let banner = model.view().bot_check.expect("the bot-check banner");
    assert_eq!(banner.action_label, OPEN_SIGN_IN_WINDOW);
    assert_eq!(
        input(&mut model, BrowserPaneInput::OpenSignInWindow),
        vec![BrowserPaneCommand::OpenSignInWindow]
    );
    model.update(BrowserPaneEvent::Stream {
        generation: 1,
        item: state(false),
    });
    assert!(model.view().bot_check.is_none());
}

#[test]
fn a_closed_page_reopens_on_reload_and_a_failed_stream_says_why() {
    let (mut model, _, a, _) = shown();
    model.update(BrowserPaneEvent::Stream {
        generation: 1,
        item: BrowserTabStream::Closed,
    });
    assert!(model.view().frame.is_none());
    assert_eq!(
        input(&mut model, BrowserPaneInput::Reload),
        vec![
            BrowserPaneCommand::Reload { tab_id: a.id },
            BrowserPaneCommand::Stream {
                tab_id: a.id,
                generation: 2,
                viewport: PANE,
            },
        ]
    );
    // A stale failure is ignored; the live one's reason shows.
    model.update(BrowserPaneEvent::StreamFailed {
        generation: 1,
        message: "old".to_owned(),
    });
    assert!(model.view().error.is_none());
    model.update(BrowserPaneEvent::StreamFailed {
        generation: 2,
        message: "No browser is installed".to_owned(),
    });
    let view = model.view();
    assert_eq!(view.error.as_deref(), Some("No browser is installed"));
    assert!(!view.loading);
}

#[test]
fn close_selected_closes_the_selected_tab_and_nothing_without_one() {
    let (mut model, _, a, b) = shown();
    assert_eq!(
        input(&mut model, BrowserPaneInput::CloseSelected),
        vec![
            BrowserPaneCommand::Close { tab_id: a.id },
            BrowserPaneCommand::Stream {
                tab_id: b.id,
                generation: 2,
                viewport: PANE,
            },
        ]
    );
    assert_eq!(
        input(&mut model, BrowserPaneInput::CloseSelected),
        vec![
            BrowserPaneCommand::Close { tab_id: b.id },
            BrowserPaneCommand::Unstream,
        ]
    );
    assert!(input(&mut model, BrowserPaneInput::CloseSelected).is_empty());
}

#[test]
fn retargeting_hides_the_last_thread_and_keeps_counting_generations() {
    let (mut model, chat, _, _) = shown();
    assert!(model.retarget(Some(chat)).is_empty(), "the same thread");
    let other = ChatId::new_v7();
    assert_eq!(
        model.retarget(Some(other)),
        vec![
            BrowserPaneCommand::Unstream,
            BrowserPaneCommand::UnsubscribeTabs
        ]
    );
    assert_eq!(model.chat_id(), Some(other));
    assert!(!model.visible() && model.view().tabs.is_empty());
    input(&mut model, BrowserPaneInput::Show { viewport: PANE });
    let c = tab(other, "https://c.example/", true);
    // Generation 1 was the last thread's stream: this one is 2.
    assert_eq!(
        tabs(&mut model, other, std::slice::from_ref(&c)),
        vec![BrowserPaneCommand::Stream {
            tab_id: c.id,
            generation: 2,
            viewport: PANE,
        }]
    );
    // The last thread's list is not this one's.
    assert!(tabs(&mut model, chat, &[]).is_empty());
    assert_eq!(model.view().tabs.len(), 1);
}

fn found(
    model: &mut BrowserPaneModel,
    tab_id: BrowserTabId,
    query: &str,
    count: u32,
    current: Option<u32>,
) {
    model.update(BrowserPaneEvent::Found {
        tab_id,
        query: query.to_owned(),
        found: BrowserFound { count, current },
    });
}

fn find_command(tab_id: BrowserTabId, query: &str, index: u32) -> BrowserPaneCommand {
    BrowserPaneCommand::Find {
        tab_id,
        query: query.to_owned(),
        index,
    }
}

#[test]
fn find_searches_as_typed_steps_both_ways_with_wrap_and_clears_on_close() {
    let (mut model, _, a, _) = shown();
    assert!(model.view().find.is_none());
    assert!(input(&mut model, BrowserPaneInput::OpenFind).is_empty());
    let bar = model.view().find.expect("the find bar");
    assert_eq!((bar.query.as_str(), bar.count_label.as_str()), ("", ""));
    assert!(!bar.can_step);
    assert_eq!(bar.focus, 1);
    // ⌘F again keeps the bar and puts the keyboard back in it.
    input(&mut model, BrowserPaneInput::OpenFind);
    assert_eq!(model.view().find.map(|f| f.focus), Some(2));
    // Nothing to step through before a query.
    assert!(input(&mut model, BrowserPaneInput::FindNext).is_empty());

    for (text, expected) in [("w", "w"), ("wo", "wo")] {
        assert_eq!(
            input(
                &mut model,
                BrowserPaneInput::SetFindQuery {
                    text: text.to_owned()
                }
            ),
            vec![find_command(a.id, expected, 0)]
        );
    }
    // The answer for the older query is dropped; the newer one shows.
    found(&mut model, a.id, "w", 9, Some(0));
    assert_eq!(
        model.view().find.map(|f| f.count_label),
        Some(String::new())
    );
    found(&mut model, a.id, "wo", 3, Some(0));
    let bar = model.view().find.expect("the find bar");
    assert_eq!(bar.count_label, "1 of 3");
    assert!(bar.can_step);

    assert_eq!(
        input(&mut model, BrowserPaneInput::FindNext),
        vec![find_command(a.id, "wo", 1)]
    );
    found(&mut model, a.id, "wo", 3, Some(2));
    assert_eq!(
        input(&mut model, BrowserPaneInput::FindNext),
        vec![find_command(a.id, "wo", 0)],
        "after the last, the first"
    );
    found(&mut model, a.id, "wo", 3, Some(0));
    assert_eq!(
        input(&mut model, BrowserPaneInput::FindPrevious),
        vec![find_command(a.id, "wo", 2)],
        "before the first, the last"
    );

    found(&mut model, a.id, "wo", 0, None);
    assert_eq!(
        model.view().find.map(|f| f.count_label),
        Some("No matches".to_owned())
    );
    assert!(input(&mut model, BrowserPaneInput::FindNext).is_empty());

    assert_eq!(
        input(&mut model, BrowserPaneInput::CloseFind),
        vec![find_command(a.id, "", 0)],
        "closing clears the highlights"
    );
    assert!(model.view().find.is_none());
    assert!(input(&mut model, BrowserPaneInput::CloseFind).is_empty());
}

#[test]
fn find_resets_on_navigation_and_closes_on_another_tab_or_hiding() {
    let (mut model, _, a, b) = shown();
    // No find without a page streaming.
    let mut idle = BrowserPaneModel::new(Some(ChatId::new_v7()));
    input(&mut idle, BrowserPaneInput::OpenFind);
    assert!(idle.view().find.is_none());

    input(&mut model, BrowserPaneInput::OpenFind);
    input(
        &mut model,
        BrowserPaneInput::SetFindQuery {
            text: "x".to_owned(),
        },
    );
    found(&mut model, a.id, "x", 2, Some(0));
    // The page navigated: the daemon cleared the highlights; the query stays, with no count.
    let state = |url: &str| BrowserTabStream::State {
        url: url.to_owned(),
        title: String::new(),
        live: BrowserTabLive::default(),
    };
    model.update(BrowserPaneEvent::Stream {
        generation: 1,
        item: state("https://a.example/"),
    });
    assert_eq!(
        model.view().find.map(|f| f.count_label),
        Some("1 of 2".to_owned()),
        "the same address is no navigation"
    );
    model.update(BrowserPaneEvent::Stream {
        generation: 1,
        item: state("https://a.example/next"),
    });
    let bar = model.view().find.expect("the find bar stays");
    assert_eq!((bar.query.as_str(), bar.count_label.as_str()), ("x", ""));
    assert_eq!(
        input(&mut model, BrowserPaneInput::FindNext),
        vec![find_command(a.id, "x", 0)],
        "Enter searches again from the first"
    );

    // Another tab: the old page's highlights are cleared and the bar closes.
    let commands = input(
        &mut model,
        BrowserPaneInput::SelectTab {
            tab_id: b.id.to_string(),
        },
    );
    assert_eq!(commands[0], BrowserPaneCommand::Select { tab_id: b.id });
    assert_eq!(commands[1], find_command(a.id, "", 0));
    assert!(matches!(commands[2], BrowserPaneCommand::Stream { tab_id, .. } if tab_id == b.id));
    assert!(model.view().find.is_none());
    // A late answer for the closed bar changes nothing.
    found(&mut model, a.id, "x", 5, Some(1));
    assert!(model.view().find.is_none());

    input(&mut model, BrowserPaneInput::OpenFind);
    input(
        &mut model,
        BrowserPaneInput::SetFindQuery {
            text: "y".to_owned(),
        },
    );
    assert_eq!(
        input(&mut model, BrowserPaneInput::Hide),
        vec![
            find_command(b.id, "", 0),
            BrowserPaneCommand::Unstream,
            BrowserPaneCommand::UnsubscribeTabs
        ]
    );
}

/// A shown pane on the daemon's machine (native drawing available) of a thread with a local tab
/// `dev` (selected) and a public one `docs`.
fn shown_native() -> (BrowserPaneModel, ChatId, BrowserTab, BrowserTab) {
    let chat = ChatId::new_v7();
    let mut model = BrowserPaneModel::new(Some(chat));
    assert!(
        input(
            &mut model,
            BrowserPaneInput::NativeEngine {
                available: true,
                host_name: Some("studio".to_owned()),
            }
        )
        .is_empty()
    );
    let (dev, docs) = (
        tab(chat, "http://localhost:3000/", true),
        tab(chat, "https://docs.example/", false),
    );
    input(&mut model, BrowserPaneInput::Show { viewport: PANE });
    // The local tab is the app's to draw: nothing is streamed.
    assert!(tabs(&mut model, chat, &[dev.clone(), docs.clone()]).is_empty());
    (model, chat, dev, docs)
}

#[test]
fn a_local_tab_is_drawn_natively_and_a_public_one_streams() {
    let (mut model, _, dev, docs) = shown_native();
    let view = model.view();
    assert!(view.native);
    assert_eq!(view.engine_label.as_deref(), Some("Local"));
    assert!(!view.loading, "no frame to wait for");
    assert_eq!(
        view.tabs.iter().map(|t| t.native).collect::<Vec<_>>(),
        [true, false]
    );

    assert_eq!(
        input(
            &mut model,
            BrowserPaneInput::SelectTab {
                tab_id: docs.id.to_string(),
            }
        ),
        vec![
            BrowserPaneCommand::Select { tab_id: docs.id },
            BrowserPaneCommand::Stream {
                tab_id: docs.id,
                generation: 1,
                viewport: PANE,
            },
        ]
    );
    assert!(!model.view().native);
    assert_eq!(
        model.view().engine_label.as_deref(),
        Some("Signed-in profile")
    );
    // Back on the local tab: the stream stops.
    assert_eq!(
        input(
            &mut model,
            BrowserPaneInput::SelectTab {
                tab_id: dev.id.to_string(),
            }
        ),
        vec![
            BrowserPaneCommand::Select { tab_id: dev.id },
            BrowserPaneCommand::Unstream,
        ]
    );
}

#[test]
fn without_native_drawing_every_tab_streams() {
    let (model, ..) = shown();
    assert!(!model.view().native);
    let chat = ChatId::new_v7();
    let mut model = BrowserPaneModel::new(Some(chat));
    input(&mut model, BrowserPaneInput::Show { viewport: PANE });
    let dev = tab(chat, "http://localhost:3000/", true);
    assert_eq!(
        tabs(&mut model, chat, std::slice::from_ref(&dev)),
        vec![BrowserPaneCommand::Stream {
            tab_id: dev.id,
            generation: 1,
            viewport: PANE,
        }]
    );
    assert!(!model.view().tabs[0].native);
}

#[test]
fn the_webview_reports_its_page_and_the_bar_drives_it() {
    let (mut model, _, dev, _) = shown_native();
    let id = dev.id.to_string();
    // A link inside the dev server: shown, and kept with the daemon.
    assert_eq!(
        input(
            &mut model,
            BrowserPaneInput::NativeState {
                tab_id: id.clone(),
                url: "http://localhost:3000/about".to_owned(),
                title: "About".to_owned(),
                loading: true,
                can_go_back: true,
                can_go_forward: false,
            }
        ),
        vec![BrowserPaneCommand::Navigate {
            tab_id: dev.id,
            url: "http://localhost:3000/about".to_owned(),
        }]
    );
    let view = model.view();
    assert_eq!(view.address, "http://localhost:3000/about");
    assert_eq!(view.tabs[0].title, "About");
    assert!(view.loading && view.can_stop && view.can_go_back && !view.can_go_forward);
    // The same page again (its load finished): nothing to keep.
    assert!(
        input(
            &mut model,
            BrowserPaneInput::NativeState {
                tab_id: id.clone(),
                url: "http://localhost:3000/about".to_owned(),
                title: "About".to_owned(),
                loading: false,
                can_go_back: true,
                can_go_forward: false,
            }
        )
        .is_empty()
    );
    // The daemon's list (no title for a page it never opened) keeps the webview's title.
    let kept = BrowserTab {
        url: "http://localhost:3000/about".to_owned(),
        ..dev.clone()
    };
    tabs(&mut model, dev.chat_id, std::slice::from_ref(&kept));
    assert_eq!(model.view().tabs[0].title, "About");

    // Back, Forward, Reload, Stop and a typed local address are the webview's, in order.
    for page in [
        BrowserPaneInput::Back,
        BrowserPaneInput::Forward,
        BrowserPaneInput::Reload,
        BrowserPaneInput::Stop,
    ] {
        assert!(input(&mut model, page).is_empty());
    }
    input(
        &mut model,
        BrowserPaneInput::SetAddress {
            text: "localhost:3000/new".to_owned(),
        },
    );
    assert_eq!(
        input(&mut model, BrowserPaneInput::CommitAddress),
        vec![BrowserPaneCommand::Navigate {
            tab_id: dev.id,
            url: "http://localhost:3000/new".to_owned(),
        }]
    );
    let requests = model.view().native_requests;
    assert_eq!(
        requests
            .iter()
            .map(|r| r.action.clone())
            .collect::<Vec<_>>(),
        [
            BrowserNativeAction::Back,
            BrowserNativeAction::Forward,
            BrowserNativeAction::Reload,
            BrowserNativeAction::Stop,
            BrowserNativeAction::Load {
                url: "http://localhost:3000/new".to_owned(),
            },
        ]
    );
    assert!(requests.windows(2).all(|pair| pair[0].seq < pair[1].seq));
    assert!(requests.iter().all(|r| r.tab_id == id));
}

#[test]
fn typing_a_public_address_moves_a_native_tab_to_the_profile_and_back() {
    let (mut model, _, dev, _) = shown_native();
    input(
        &mut model,
        BrowserPaneInput::SetAddress {
            text: "github.com".to_owned(),
        },
    );
    assert_eq!(
        input(&mut model, BrowserPaneInput::CommitAddress),
        vec![
            BrowserPaneCommand::Navigate {
                tab_id: dev.id,
                url: "https://github.com".to_owned(),
            },
            BrowserPaneCommand::Stream {
                tab_id: dev.id,
                generation: 1,
                viewport: PANE,
            },
        ]
    );
    assert!(!model.view().native);
    assert!(model.view().native_requests.is_empty());

    // A streamed page that redirects to a local address (a sign-in's callback) stays streamed.
    model.update(BrowserPaneEvent::Stream {
        generation: 1,
        item: BrowserTabStream::State {
            url: "http://localhost:3000/callback".to_owned(),
            title: String::new(),
            live: BrowserTabLive::default(),
        },
    });
    assert!(!model.view().native);

    // Typing a local address brings it back.
    input(
        &mut model,
        BrowserPaneInput::SetAddress {
            text: "localhost:3000".to_owned(),
        },
    );
    assert_eq!(
        input(&mut model, BrowserPaneInput::CommitAddress),
        vec![
            BrowserPaneCommand::Navigate {
                tab_id: dev.id,
                url: "http://localhost:3000".to_owned(),
            },
            BrowserPaneCommand::Unstream,
        ]
    );
    assert!(model.view().native);
}

#[test]
fn a_webview_that_cannot_be_made_falls_back_to_a_streamed_tab() {
    let (mut model, chat, dev, _) = shown_native();
    assert_eq!(
        input(
            &mut model,
            BrowserPaneInput::NativeFailed {
                tab_id: dev.id.to_string(),
                message: "no child webviews on Wayland".to_owned(),
            }
        ),
        vec![BrowserPaneCommand::Stream {
            tab_id: dev.id,
            generation: 1,
            viewport: PANE,
        }]
    );
    let view = model.view();
    assert!(!view.native && !view.tabs[0].native);
    assert_eq!(view.engine_label.as_deref(), Some("Signed-in profile"));
    assert!(
        view.error
            .is_some_and(|e| e.contains("no child webviews on Wayland"))
    );
    // Said once; and it stays streamed when the list comes again or an address is typed.
    assert!(
        input(
            &mut model,
            BrowserPaneInput::NativeFailed {
                tab_id: dev.id.to_string(),
                message: "again".to_owned(),
            }
        )
        .is_empty()
    );
    assert!(tabs(&mut model, chat, std::slice::from_ref(&dev)).is_empty());
    input(
        &mut model,
        BrowserPaneInput::SetAddress {
            text: "localhost:4000".to_owned(),
        },
    );
    input(&mut model, BrowserPaneInput::CommitAddress);
    assert!(!model.view().native);
    // A late report from the gone webview changes nothing.
    assert!(
        input(
            &mut model,
            BrowserPaneInput::NativeState {
                tab_id: dev.id.to_string(),
                url: "http://localhost:3000/x".to_owned(),
                title: "X".to_owned(),
                loading: false,
                can_go_back: false,
                can_go_forward: false,
            }
        )
        .is_empty()
    );
}

#[test]
fn stream_selected_sends_a_native_tab_to_the_profile() {
    let (mut model, _, dev, _) = shown_native();
    assert_eq!(
        input(&mut model, BrowserPaneInput::StreamSelected),
        vec![BrowserPaneCommand::Stream {
            tab_id: dev.id,
            generation: 1,
            viewport: PANE,
        }]
    );
    assert!(!model.view().native);
    assert!(model.view().error.is_none());
    assert!(input(&mut model, BrowserPaneInput::StreamSelected).is_empty());
}

/// A shown pane on a paired client that loads local pages through the preview tunnel, of a
/// thread with a local tab `dev` (selected) and a public one `docs`. `dev`'s tunnel was asked for.
fn shown_tunneled() -> (BrowserPaneModel, ChatId, BrowserTab, BrowserTab) {
    let chat = ChatId::new_v7();
    let mut model = BrowserPaneModel::new(Some(chat));
    assert!(
        input(
            &mut model,
            BrowserPaneInput::TunnelEngine { available: true }
        )
        .is_empty()
    );
    let (dev, docs) = (
        tab(chat, "http://localhost:5173/app?x=1", true),
        tab(chat, "https://docs.example/", false),
    );
    input(&mut model, BrowserPaneInput::Show { viewport: PANE });
    assert_eq!(
        tabs(&mut model, chat, &[dev.clone(), docs.clone()]),
        vec![BrowserPaneCommand::OpenTunnel {
            tab_id: dev.id,
            port: 5173,
        }]
    );
    (model, chat, dev, docs)
}

#[test]
fn a_local_client_loads_localhost_directly_and_never_tunnels() {
    let (model, ..) = shown_native();
    let view = model.view();
    assert_eq!(
        view.tabs[0].native_url.as_deref(),
        Some("http://localhost:3000/")
    );
    assert_eq!(view.tabs[1].native_url, None);
    assert!(model.tunnels.is_empty());
}

#[test]
fn a_paired_client_loads_a_local_tab_through_its_tunnel() {
    let (mut model, _, dev, _) = shown_tunneled();
    // Until the tunnel opens there is nothing to load: the pane waits.
    let view = model.view();
    assert!(view.native && view.loading);
    assert_eq!(view.tabs[0].native_url, None);
    assert_eq!(
        view.engine_detail.as_deref(),
        Some(
            "Drawn by this device's own webview, from the host through its preview tunnel. \
             Sign-ins from the browser profile do not apply."
        )
    );
    // An answer for another port is not this tunnel's.
    model.update(BrowserPaneEvent::TunnelOpened {
        tab_id: dev.id,
        port: 9999,
        origin: "http://127.0.0.1:1".to_owned(),
    });
    assert_eq!(model.view().tabs[0].native_url, None);
    assert!(
        model
            .update(BrowserPaneEvent::TunnelOpened {
                tab_id: dev.id,
                port: 5173,
                origin: "http://127.0.0.1:61234".to_owned(),
            })
            .is_empty()
    );
    let view = model.view();
    assert!(!view.loading);
    assert_eq!(
        view.tabs[0].native_url.as_deref(),
        Some("http://127.0.0.1:61234/app?x=1")
    );
    // The address bar keeps the host's address.
    assert_eq!(view.address, "http://localhost:5173/app?x=1");

    // The webview's reports are mapped back to the host's address.
    assert_eq!(
        input(
            &mut model,
            BrowserPaneInput::NativeState {
                tab_id: dev.id.to_string(),
                url: "http://127.0.0.1:61234/about#team".to_owned(),
                title: "About".to_owned(),
                loading: false,
                can_go_back: true,
                can_go_forward: false,
            }
        ),
        vec![BrowserPaneCommand::Navigate {
            tab_id: dev.id,
            url: "http://localhost:5173/about#team".to_owned(),
        }]
    );
    assert_eq!(model.view().address, "http://localhost:5173/about#team");

    // A typed address on the same port loads through the tunnel.
    input(
        &mut model,
        BrowserPaneInput::SetAddress {
            text: "localhost:5173/new".to_owned(),
        },
    );
    input(&mut model, BrowserPaneInput::CommitAddress);
    assert_eq!(
        model
            .view()
            .native_requests
            .last()
            .map(|r| r.action.clone()),
        Some(BrowserNativeAction::Load {
            url: "http://127.0.0.1:61234/new".to_owned(),
        })
    );

    // Another port needs its own tunnel: the old one closes and the load waits for the new one.
    input(
        &mut model,
        BrowserPaneInput::SetAddress {
            text: "localhost:6006".to_owned(),
        },
    );
    assert_eq!(
        input(&mut model, BrowserPaneInput::CommitAddress),
        vec![
            BrowserPaneCommand::Navigate {
                tab_id: dev.id,
                url: "http://localhost:6006".to_owned(),
            },
            BrowserPaneCommand::CloseTunnel {
                tab_id: dev.id,
                port: 5173,
            },
            BrowserPaneCommand::OpenTunnel {
                tab_id: dev.id,
                port: 6006,
            },
        ]
    );
    let view = model.view();
    assert_eq!(view.tabs[0].native_url, None);
    assert!(view.native_requests.iter().all(|r| r.action
        != BrowserNativeAction::Load {
            url: "http://localhost:6006".to_owned(),
        }));
    model.update(BrowserPaneEvent::TunnelOpened {
        tab_id: dev.id,
        port: 6006,
        origin: "http://127.0.0.1:61300".to_owned(),
    });
    assert_eq!(
        model.view().tabs[0].native_url.as_deref(),
        Some("http://127.0.0.1:61300")
    );
}

#[test]
fn an_https_local_tab_and_a_failed_tunnel_stream_from_the_profile() {
    let chat = ChatId::new_v7();
    let mut model = BrowserPaneModel::new(Some(chat));
    input(
        &mut model,
        BrowserPaneInput::TunnelEngine { available: true },
    );
    input(&mut model, BrowserPaneInput::Show { viewport: PANE });
    // The tunnel speaks plain HTTP: an https dev server is streamed.
    let secure = tab(chat, "https://localhost:8443/", true);
    assert_eq!(
        tabs(&mut model, chat, std::slice::from_ref(&secure)),
        vec![BrowserPaneCommand::Stream {
            tab_id: secure.id,
            generation: 1,
            viewport: PANE,
        }]
    );

    let (mut model, _, dev, _) = shown_tunneled();
    assert_eq!(
        model.update(BrowserPaneEvent::TunnelFailed {
            tab_id: dev.id,
            port: 5173,
            message: "the fingerprint is not valid".to_owned(),
        }),
        vec![BrowserPaneCommand::Stream {
            tab_id: dev.id,
            generation: 1,
            viewport: PANE,
        }]
    );
    let view = model.view();
    assert!(!view.native && !view.tabs[0].native);
    assert!(
        view.error
            .as_deref()
            .is_some_and(|e| e.contains("preview tunnel")),
        "{view:?}"
    );
}

#[test]
fn a_closed_tab_or_another_thread_closes_its_tunnel() {
    let (mut model, chat, dev, docs) = shown_tunneled();
    let docs = BrowserTab {
        selected: true,
        ..docs
    };
    assert_eq!(
        tabs(&mut model, chat, std::slice::from_ref(&docs)),
        vec![
            BrowserPaneCommand::Stream {
                tab_id: docs.id,
                generation: 1,
                viewport: PANE,
            },
            BrowserPaneCommand::CloseTunnel {
                tab_id: dev.id,
                port: 5173,
            },
        ]
    );

    let (mut model, _, dev, _) = shown_tunneled();
    let commands = model.retarget(Some(ChatId::new_v7()));
    assert!(
        commands.contains(&BrowserPaneCommand::CloseTunnel {
            tab_id: dev.id,
            port: 5173,
        }),
        "{commands:?}"
    );
    // The new thread's pane still tunnels.
    assert!(model.engine_host.via_tunnel());
}

fn preset(id: &str) -> BrowserPaneInput {
    BrowserPaneInput::SetViewport {
        choice: BrowserViewportChoice::Preset { id: id.to_owned() },
    }
}

#[test]
fn a_preset_lays_the_streamed_page_out_as_that_device_and_rotation_swaps_its_sides() {
    let (mut model, chat, a, b) = shown();
    model.update(BrowserPaneEvent::Stream {
        generation: 1,
        item: BrowserTabStream::Attached { viewer: 3 },
    });
    let phone = BrowserViewport {
        width: 375.0,
        height: 667.0,
        scale: 2.0,
        mobile: true,
        color_scheme: None,
    };
    assert_eq!(
        input(&mut model, preset("iphone-se")),
        vec![BrowserPaneCommand::Resize {
            tab_id: a.id,
            viewer: 3,
            viewport: phone,
        }]
    );
    let view = model.view();
    assert_eq!(view.viewport.label, "iPhone SE");
    assert_eq!(view.viewport.size_label.as_deref(), Some("375 \u{d7} 667"));
    assert!(view.viewport.can_rotate);
    assert!(
        view.viewport
            .options
            .iter()
            .any(|option| option.selected && option.label == "iPhone SE")
    );
    // 667 + 2 × 16 does not fit 600: shrunk to fit, centred.
    let device = view.device.expect("a sized page");
    assert!(device.zoom < 1.0 && !device.resizable);
    assert!((device.height - (600.0 - 32.0)).abs() < 1e-9);
    assert!((device.x - (800.0 - device.width) / 2.0).abs() < 1e-9);

    // Input on the drawn page is in the page's own points.
    let click = BrowserInput::Mouse {
        event: BrowserMouseKind::Press,
        x: device.x + 10.0 * device.zoom,
        y: device.y + 20.0 * device.zoom,
        button: BrowserMouseButton::Left,
        click_count: 1,
        modifiers: 0,
    };
    let sent = input(&mut model, BrowserPaneInput::Page { input: click });
    let [
        BrowserPaneCommand::Input {
            viewport,
            input: BrowserInput::Mouse { x, y, .. },
            ..
        },
    ] = sent.as_slice()
    else {
        panic!("one input: {sent:?}");
    };
    assert_eq!(*viewport, phone);
    assert!((x - 10.0).abs() < 1e-9 && (y - 20.0).abs() < 1e-9);

    assert_eq!(
        input(&mut model, BrowserPaneInput::RotateViewport),
        vec![BrowserPaneCommand::Resize {
            tab_id: a.id,
            viewer: 3,
            viewport: BrowserViewport {
                width: 667.0,
                height: 375.0,
                ..phone
            },
        }]
    );
    assert_eq!(
        model.view().viewport.size_label.as_deref(),
        Some("667 \u{d7} 375")
    );

    // Per tab: b was seen before the choice, so it still fills the pane.
    let commands = input(
        &mut model,
        BrowserPaneInput::SelectTab {
            tab_id: b.id.to_string(),
        },
    );
    assert!(commands.contains(&BrowserPaneCommand::Stream {
        tab_id: b.id,
        generation: 2,
        viewport: PANE,
    }));
    assert_eq!(model.view().viewport.label, "Fill");
    assert_eq!(model.view().device, None);

    // A new tab of the thread starts on its last choice.
    let c = tab(chat, "https://c.example/", true);
    let commands = model.update(BrowserPaneEvent::TabOpened(c.clone()));
    assert!(commands.contains(&BrowserPaneCommand::Stream {
        tab_id: c.id,
        generation: 3,
        viewport: BrowserViewport {
            width: 667.0,
            height: 375.0,
            ..phone
        },
    }));

    // Fill again: the pane's size.
    model.update(BrowserPaneEvent::Stream {
        generation: 3,
        item: BrowserTabStream::Attached { viewer: 4 },
    });
    assert_eq!(
        input(
            &mut model,
            BrowserPaneInput::SetViewport {
                choice: BrowserViewportChoice::Fill
            }
        ),
        vec![BrowserPaneCommand::Resize {
            tab_id: c.id,
            viewer: 4,
            viewport: PANE,
        }]
    );
    assert!(!model.view().viewport.can_rotate);
}

#[test]
fn freeform_starts_at_the_page_size_and_its_handles_resize_it() {
    let (mut model, _, a, _) = shown();
    model.update(BrowserPaneEvent::Stream {
        generation: 1,
        item: BrowserTabStream::Attached { viewer: 1 },
    });
    assert!(
        input(
            &mut model,
            BrowserPaneInput::ResizeViewport {
                width: 300.0,
                height: 300.0
            }
        )
        .is_empty(),
        "only a freeform viewport is dragged"
    );
    assert_eq!(
        input(
            &mut model,
            BrowserPaneInput::SetViewport {
                choice: BrowserViewportChoice::Freeform
            }
        ),
        vec![BrowserPaneCommand::Resize {
            tab_id: a.id,
            viewer: 1,
            viewport: BrowserViewport {
                width: 768.0,
                height: 568.0,
                ..PANE
            },
        }],
        "the pane's size inside the handles' margin, at the screen's scale"
    );
    assert_eq!(
        input(
            &mut model,
            BrowserPaneInput::ResizeViewport {
                width: 500.4,
                height: 20.0
            }
        ),
        vec![BrowserPaneCommand::Resize {
            tab_id: a.id,
            viewer: 1,
            viewport: BrowserViewport {
                width: 500.0,
                height: 120.0,
                ..PANE
            },
        }]
    );
    let device = model.view().device.expect("sized");
    assert!(device.resizable);
    assert_eq!(device.size_label, "500 \u{d7} 120");
    assert_eq!((device.width, device.zoom), (500.0, 1.0));
}

#[test]
fn a_native_tab_is_placed_at_its_preset_without_a_stream() {
    let chat = ChatId::new_v7();
    let mut model = BrowserPaneModel::new(Some(chat));
    input(
        &mut model,
        BrowserPaneInput::NativeEngine {
            available: true,
            host_name: None,
        },
    );
    input(&mut model, BrowserPaneInput::Show { viewport: PANE });
    let local = tab(chat, "http://localhost:5173/", true);
    assert!(tabs(&mut model, chat, std::slice::from_ref(&local)).is_empty());
    assert!(input(&mut model, preset("ipad-mini")).is_empty());
    let view = model.view();
    assert!(view.native);
    let device = view.device.expect("sized");
    assert_eq!(device.size_label, "744 \u{d7} 1133");
    assert!(device.zoom < 1.0);
    assert!(input(&mut model, preset("no-such-device")).is_empty());
    assert_eq!(model.view().viewport.label, "iPad mini");
}

fn attached(model: &mut BrowserPaneModel) {
    model.update(BrowserPaneEvent::Stream {
        generation: 1,
        item: BrowserTabStream::Attached { viewer: 1 },
    });
}

#[test]
fn zoom_changes_one_tab_and_lays_its_page_out_as_a_browser_zoom_would() {
    let (mut model, _, a, b) = shown();
    attached(&mut model);
    assert_eq!(model.view().zoom_label, None);
    assert!((model.view().page_zoom - 1.0).abs() < f64::EPSILON);
    // ⌘+: 110%, the page laid out narrower at a larger scale, the frame the same size.
    let zoomed = BrowserViewport {
        width: 800.0 / 1.1,
        height: 600.0 / 1.1,
        scale: 2.0 * 1.1,
        ..PANE
    };
    assert_eq!(
        input(&mut model, BrowserPaneInput::ZoomIn),
        vec![BrowserPaneCommand::Resize {
            tab_id: a.id,
            viewer: 1,
            viewport: zoomed,
        }]
    );
    assert_eq!(model.view().zoom_label.as_deref(), Some("110%"));
    input(&mut model, BrowserPaneInput::ZoomIn);
    let zoomed = BrowserViewport {
        width: 640.0,
        height: 480.0,
        scale: 2.5,
        ..PANE
    };
    // A click in pane points lands on the page's own points.
    let click = |x: f64, y: f64| BrowserInput::Mouse {
        event: BrowserMouseKind::Press,
        x,
        y,
        button: BrowserMouseButton::Left,
        click_count: 1,
        modifiers: 0,
    };
    assert_eq!(
        input(
            &mut model,
            BrowserPaneInput::Page {
                input: click(125.0, 250.0)
            }
        ),
        vec![BrowserPaneCommand::Input {
            tab_id: a.id,
            viewport: zoomed,
            input: click(100.0, 200.0),
        }]
    );
    // The other tab is at the default.
    input(
        &mut model,
        BrowserPaneInput::SelectTab {
            tab_id: b.id.to_string(),
        },
    );
    assert_eq!(model.view().zoom_label, None);
    input(
        &mut model,
        BrowserPaneInput::SelectTab {
            tab_id: a.id.to_string(),
        },
    );
    assert_eq!(model.view().zoom_label.as_deref(), Some("125%"));
    // ⌘- three times, then ⌘0: back to the default.
    input(&mut model, BrowserPaneInput::ZoomOut);
    input(&mut model, BrowserPaneInput::ZoomOut);
    input(&mut model, BrowserPaneInput::ZoomOut);
    assert_eq!(model.view().zoom_label.as_deref(), Some("90%"));
    input(&mut model, BrowserPaneInput::ResetZoom);
    assert_eq!(model.view().zoom_label, None);
}

#[test]
fn the_default_zoom_opens_every_tab_and_a_zoomed_one_keeps_its_own() {
    let (mut model, _, a, b) = shown();
    attached(&mut model);
    input(&mut model, BrowserPaneInput::ZoomOut);
    let commands = model.set_page_defaults(PageDefaults {
        zoom: 125,
        ..PageDefaults::default()
    });
    assert!(commands.is_empty(), "the selected tab has its own zoom");
    assert_eq!(model.view().zoom_label.as_deref(), Some("90%"));
    input(
        &mut model,
        BrowserPaneInput::SelectTab {
            tab_id: b.id.to_string(),
        },
    );
    let view = model.view();
    assert_eq!(view.zoom_label.as_deref(), Some("125%"));
    assert!((view.page_zoom - 1.25).abs() < 1e-9);
    // ⌘0 is the default zoom, not 100%.
    input(
        &mut model,
        BrowserPaneInput::SelectTab {
            tab_id: a.id.to_string(),
        },
    );
    input(&mut model, BrowserPaneInput::ResetZoom);
    assert_eq!(model.view().zoom_label.as_deref(), Some("125%"));
}

#[test]
fn pages_see_the_apps_scheme_unless_the_setting_names_one() {
    let (mut model, _, a, _) = shown();
    attached(&mut model);
    // The UI reports the app in dark: pages follow it.
    let dark_app = BrowserViewport {
        color_scheme: Some(BrowserColorScheme::Dark),
        ..PANE
    };
    assert_eq!(
        input(&mut model, BrowserPaneInput::Resize { viewport: dark_app }),
        vec![BrowserPaneCommand::Resize {
            tab_id: a.id,
            viewer: 1,
            viewport: dark_app,
        }]
    );
    assert_eq!(model.view().page_dark, Some(true));
    // Set to light: the stream is told, and native pages too.
    let light = model.set_page_defaults(PageDefaults {
        color_scheme: PageColorScheme::Light,
        ..PageDefaults::default()
    });
    assert_eq!(
        light,
        vec![BrowserPaneCommand::Resize {
            tab_id: a.id,
            viewport: BrowserViewport {
                color_scheme: Some(BrowserColorScheme::Light),
                ..PANE
            },
            viewer: 1,
        }]
    );
    assert_eq!(model.view().page_dark, Some(false));
    // Following an app that follows the system: no scheme of its own.
    model.set_page_defaults(PageDefaults::default());
    input(&mut model, BrowserPaneInput::Resize { viewport: PANE });
    assert_eq!(model.view().page_dark, None);
}

#[test]
fn text_that_is_not_an_address_is_searched_with_the_chosen_engine() {
    let (mut model, chat, a, _) = shown();
    assert_eq!(
        model.view().address_placeholder,
        "Search Google or type an address"
    );
    input(
        &mut model,
        BrowserPaneInput::SetAddress {
            text: "rust borrow checker".to_owned(),
        },
    );
    assert_eq!(
        input(&mut model, BrowserPaneInput::CommitAddress),
        vec![BrowserPaneCommand::Navigate {
            tab_id: a.id,
            url: "https://www.google.com/search?q=rust+borrow+checker".to_owned(),
        }]
    );
    model.set_page_defaults(PageDefaults {
        search: ot_client::domain::SearchEngine::Preset("duckduckgo"),
        new_window: NewWindowTarget::SameTab,
        ..PageDefaults::default()
    });
    assert_eq!(
        model.view().address_placeholder,
        "Search DuckDuckGo or type an address"
    );
    input(&mut model, BrowserPaneInput::NewTab);
    input(
        &mut model,
        BrowserPaneInput::SetAddress {
            text: "tokio".to_owned(),
        },
    );
    assert_eq!(
        input(&mut model, BrowserPaneInput::CommitAddress),
        vec![BrowserPaneCommand::Open {
            chat_id: chat,
            url: "https://duckduckgo.com/?q=tokio".to_owned(),
        }]
    );
}

#[test]
fn a_native_tab_is_given_its_zoom() {
    let (mut model, _, _, _) = shown_native();
    input(&mut model, BrowserPaneInput::ZoomIn);
    input(&mut model, BrowserPaneInput::ZoomIn);
    let view = model.view();
    assert!(view.native);
    assert!((view.page_zoom - 1.25).abs() < 1e-9);
    assert_eq!(view.zoom_label.as_deref(), Some("125%"));
}

#[test]
fn a_native_pages_new_window_opens_a_tab_or_stays_in_its_own() {
    let (mut model, chat, dev, _) = shown_native();
    let new_window = |model: &mut BrowserPaneModel, url: &str| {
        input(
            model,
            BrowserPaneInput::NewWindow {
                tab_id: dev.id.to_string(),
                url: url.to_owned(),
            },
        )
    };
    // By default, a new tab.
    assert_eq!(
        new_window(&mut model, "http://localhost:3000/help"),
        vec![BrowserPaneCommand::Open {
            chat_id: chat,
            url: "http://localhost:3000/help".to_owned(),
        }]
    );
    // "Same tab": the tab's webview loads it and the daemon keeps the address.
    model.set_page_defaults(PageDefaults {
        new_window: NewWindowTarget::SameTab,
        ..PageDefaults::default()
    });
    assert_eq!(
        new_window(&mut model, "http://localhost:3000/help"),
        vec![BrowserPaneCommand::Navigate {
            tab_id: dev.id,
            url: "http://localhost:3000/help".to_owned(),
        }]
    );
    let view = model.view();
    assert_eq!(view.address, "http://localhost:3000/help");
    assert!(view.native_requests.iter().any(|request| request.action
        == BrowserNativeAction::Load {
            url: "http://localhost:3000/help".to_owned()
        }));
    // A public page in the same tab moves it to the profile, which streams it.
    let commands = new_window(&mut model, "https://docs.example/a");
    assert_eq!(
        commands.first(),
        Some(&BrowserPaneCommand::Navigate {
            tab_id: dev.id,
            url: "https://docs.example/a".to_owned(),
        })
    );
    assert!(commands.iter().any(
        |command| matches!(command, BrowserPaneCommand::Stream { tab_id, .. } if *tab_id == dev.id)
    ));
    // Not an address: nothing.
    assert!(new_window(&mut model, "javascript:alert(1)").is_empty());
}

fn mouse(event: BrowserMouseKind, button: BrowserMouseButton, x: f64, y: f64) -> BrowserPaneInput {
    BrowserPaneInput::Page {
        input: BrowserInput::Mouse {
            event,
            x,
            y,
            button,
            click_count: u32::from(button != BrowserMouseButton::None),
            modifiers: 0,
        },
    }
}

fn pick_command(
    tab_id: BrowserTabId,
    action: BrowserPickAction,
    x: f64,
    y: f64,
) -> BrowserPaneCommand {
    BrowserPaneCommand::Pick {
        tab_id,
        viewport: PANE,
        action,
        x,
        y,
    }
}

fn hovered(
    model: &mut BrowserPaneModel,
    tab_id: BrowserTabId,
    tag: &str,
) -> Vec<BrowserPaneCommand> {
    model.update(BrowserPaneEvent::PickAnswered {
        tab_id,
        action: BrowserPickAction::Hover,
        answer: Ok(BrowserPicked {
            hover: Some(ot_client::BrowserPickHover {
                tag: tag.to_owned(),
                width: 120,
                height: 32,
            }),
            element: None,
        }),
    })
}

#[test]
fn the_picker_needs_an_attached_stream_and_hovers_one_point_at_a_time() {
    let (mut model, _, a, _) = shown();
    let view = model.view();
    assert!(
        !view.can_pick,
        "nothing to pick from before the stream is up"
    );
    assert_eq!(view.picker_label, "Pick an element (\u{21e7}\u{2318}C)");
    assert!(input(&mut model, BrowserPaneInput::TogglePicker).is_empty());
    assert!(model.view().picker.is_none());

    attached(&mut model);
    assert!(model.view().can_pick);
    assert!(input(&mut model, BrowserPaneInput::TogglePicker).is_empty());
    let picker = model.view().picker.expect("the picker is on");
    assert_eq!(picker.hint, "Click an element to attach it to your message");
    assert_eq!(picker.hover_label, None);

    // The first move asks for the overlay; the next ones wait, and only the newest is sent.
    let move_to = |x, y| mouse(BrowserMouseKind::Move, BrowserMouseButton::None, x, y);
    assert_eq!(
        input(&mut model, move_to(10.0, 20.0)),
        vec![pick_command(a.id, BrowserPickAction::Hover, 10.0, 20.0)]
    );
    assert!(input(&mut model, move_to(11.0, 21.0)).is_empty());
    assert!(input(&mut model, move_to(12.0, 22.0)).is_empty());
    assert_eq!(
        hovered(&mut model, a.id, "button"),
        vec![pick_command(a.id, BrowserPickAction::Hover, 12.0, 22.0)]
    );
    assert_eq!(
        model.view().picker.and_then(|p| p.hover_label).as_deref(),
        Some("button \u{b7} 120 \u{d7} 32")
    );
    assert!(hovered(&mut model, a.id, "a").is_empty(), "nothing waiting");

    // The wheel still scrolls the page; a right press and a release are the picker's.
    let wheel = BrowserPaneInput::Page {
        input: BrowserInput::Wheel {
            x: 5.0,
            y: 5.0,
            delta_x: 0.0,
            delta_y: 40.0,
            modifiers: 0,
        },
    };
    assert!(matches!(
        input(&mut model, wheel).as_slice(),
        [BrowserPaneCommand::Input { .. }]
    ));
    assert!(
        input(
            &mut model,
            mouse(BrowserMouseKind::Press, BrowserMouseButton::Right, 1.0, 1.0)
        )
        .is_empty()
    );
    assert!(
        input(
            &mut model,
            mouse(
                BrowserMouseKind::Release,
                BrowserMouseButton::Right,
                1.0,
                1.0
            )
        )
        .is_empty()
    );

    // Esc cancels: the overlay comes off the page.
    let esc = BrowserPaneInput::Page {
        input: BrowserInput::Key {
            event: BrowserKeyKind::Down,
            key: "Escape".to_owned(),
            code: "Escape".to_owned(),
            text: None,
            key_code: Some(27),
            modifiers: 0,
        },
    };
    assert_eq!(
        input(&mut model, esc),
        vec![pick_command(a.id, BrowserPickAction::Clear, 0.0, 0.0)]
    );
    assert!(model.view().picker.is_none());
    // Input is the page's again.
    assert!(matches!(
        input(&mut model, move_to(1.0, 1.0)).as_slice(),
        [BrowserPaneCommand::Input { .. }]
    ));
}

#[test]
fn a_click_picks_the_element_and_attaches_it_with_its_crop() {
    let (mut model, _, a, _) = shown();
    attached(&mut model);
    input(&mut model, BrowserPaneInput::TogglePicker);
    assert_eq!(
        input(
            &mut model,
            mouse(
                BrowserMouseKind::Press,
                BrowserMouseButton::Left,
                30.0,
                40.0
            )
        ),
        vec![pick_command(a.id, BrowserPickAction::Pick, 30.0, 40.0)]
    );
    // Once a pick is out, more presses and moves wait for it.
    assert!(
        input(
            &mut model,
            mouse(BrowserMouseKind::Press, BrowserMouseButton::Left, 1.0, 1.0)
        )
        .is_empty()
    );
    assert!(
        input(
            &mut model,
            mouse(BrowserMouseKind::Move, BrowserMouseButton::None, 1.0, 1.0)
        )
        .is_empty()
    );

    // Nothing there: still picking.
    let nothing = model.update(BrowserPaneEvent::PickAnswered {
        tab_id: a.id,
        action: BrowserPickAction::Pick,
        answer: Ok(BrowserPicked::default()),
    });
    assert!(nothing.is_empty());
    assert!(model.view().picker.is_some());

    input(
        &mut model,
        mouse(
            BrowserMouseKind::Press,
            BrowserMouseButton::Left,
            30.0,
            40.0,
        ),
    );
    let element = ot_client::BrowserPickedElement {
        url: "https://a.example/".to_owned(),
        selector: "#go".to_owned(),
        text: "Go".to_owned(),
        outer_html: "<button id=\"go\">Go</button>".to_owned(),
        x: 30,
        y: 40,
        width: 80,
        height: 24,
        crop: Some("iVBORw0K".to_owned()),
    };
    let commands = model.update(BrowserPaneEvent::PickAnswered {
        tab_id: a.id,
        action: BrowserPickAction::Pick,
        answer: Ok(BrowserPicked {
            hover: None,
            element: Some(element),
        }),
    });
    assert_eq!(
        commands,
        vec![
            pick_command(a.id, BrowserPickAction::Clear, 0.0, 0.0),
            BrowserPaneCommand::AttachPageChip(PageChipInput {
                context: crate::context_chips::PageContext::Element {
                    url: "https://a.example/".to_owned(),
                    selector: "#go".to_owned(),
                    text: "Go".to_owned(),
                    outer_html: "<button id=\"go\">Go</button>".to_owned(),
                },
                crop: Some(crate::FileInput {
                    file_name: String::new(),
                    mime: "image/png".to_owned(),
                    bytes: vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a],
                }),
            }),
        ]
    );
    assert!(
        model.view().picker.is_none(),
        "one pick, then the picker is off"
    );

    // A failed pick says why and stops.
    input(&mut model, BrowserPaneInput::TogglePicker);
    input(
        &mut model,
        mouse(BrowserMouseKind::Press, BrowserMouseButton::Left, 1.0, 1.0),
    );
    model.update(BrowserPaneEvent::PickAnswered {
        tab_id: a.id,
        action: BrowserPickAction::Pick,
        answer: Err("the page script failed".to_owned()),
    });
    assert!(model.view().picker.is_none());
    assert_eq!(
        model.view().error.as_deref(),
        Some("The element could not be picked: the page script failed")
    );
}

#[test]
fn picking_ends_and_clears_the_overlay_on_another_tab_a_navigation_or_hiding() {
    let (mut model, _, a, b) = shown();
    attached(&mut model);
    input(&mut model, BrowserPaneInput::TogglePicker);
    let commands = input(
        &mut model,
        BrowserPaneInput::SelectTab {
            tab_id: b.id.to_string(),
        },
    );
    assert_eq!(commands[0], BrowserPaneCommand::Select { tab_id: b.id });
    assert!(commands.contains(&pick_command(a.id, BrowserPickAction::Clear, 0.0, 0.0)));
    assert!(model.view().picker.is_none());

    // Back on `a`, streamed as generation 2: the page navigates.
    input(
        &mut model,
        BrowserPaneInput::SelectTab {
            tab_id: a.id.to_string(),
        },
    );
    model.update(BrowserPaneEvent::Stream {
        generation: 3,
        item: BrowserTabStream::Attached { viewer: 2 },
    });
    assert!(model.view().can_pick);
    input(&mut model, BrowserPaneInput::TogglePicker);
    let navigated = model.update(BrowserPaneEvent::Stream {
        generation: 3,
        item: BrowserTabStream::State {
            url: "https://a.example/next".to_owned(),
            title: "Next".to_owned(),
            live: BrowserTabLive::default(),
        },
    });
    assert_eq!(
        navigated,
        vec![pick_command(a.id, BrowserPickAction::Clear, 0.0, 0.0)]
    );
    assert!(model.view().picker.is_none());

    input(&mut model, BrowserPaneInput::TogglePicker);
    let hidden = input(&mut model, BrowserPaneInput::Hide);
    assert_eq!(
        hidden[0],
        pick_command(a.id, BrowserPickAction::Clear, 0.0, 0.0)
    );
    assert!(model.view().picker.is_none());
}

#[test]
fn a_native_page_runs_the_picker_itself_and_its_pick_becomes_a_chip() {
    let (mut model, _, dev, _) = shown_native();
    assert!(model.view().can_pick);
    assert!(input(&mut model, BrowserPaneInput::TogglePicker).is_empty());
    let requests = model.view().native_requests;
    assert_eq!(
        requests.last().map(|r| (&r.tab_id, &r.action)),
        Some((&dev.id.to_string(), &BrowserNativeAction::Pick { on: true }))
    );
    // Its pointer is the webview's own: pane input is not the picker's.
    assert!(
        input(
            &mut model,
            mouse(BrowserMouseKind::Move, BrowserMouseButton::None, 1.0, 1.0)
        )
        .is_empty()
    );

    let answer = r#"{"url":"http://localhost:3000/","chain":[{"tag":"a","nth":2,"count":3},{"tag":"nav","testId":"top","testIdUnique":true,"nth":1,"count":1}],"text":"Docs","outerHtml":"<a>Docs</a>","rect":{"x":1,"y":2,"width":3,"height":4},"clip":null}"#;
    let commands = input(
        &mut model,
        BrowserPaneInput::NativePicked {
            tab_id: dev.id.to_string(),
            answer: answer.to_owned(),
        },
    );
    assert_eq!(
        commands,
        vec![BrowserPaneCommand::AttachPageChip(PageChipInput {
            context: crate::context_chips::PageContext::Element {
                url: "http://localhost:3000/".to_owned(),
                selector: "[data-testid=\"top\"] > a:nth-of-type(2)".to_owned(),
                text: "Docs".to_owned(),
                outer_html: "<a>Docs</a>".to_owned(),
            },
            crop: None,
        })]
    );
    assert!(model.view().picker.is_none());
    assert_eq!(
        model
            .view()
            .native_requests
            .last()
            .map(|r| r.action.clone()),
        Some(BrowserNativeAction::Pick { on: false })
    );

    // Esc in the page: `null`, no chip.
    input(&mut model, BrowserPaneInput::TogglePicker);
    assert!(
        input(
            &mut model,
            BrowserPaneInput::NativePicked {
                tab_id: dev.id.to_string(),
                answer: "null".to_owned(),
            }
        )
        .is_empty()
    );
    assert!(model.view().picker.is_none());
    // A pick nobody asked for is dropped.
    assert!(
        input(
            &mut model,
            BrowserPaneInput::NativePicked {
                tab_id: dev.id.to_string(),
                answer: answer.to_owned(),
            }
        )
        .is_empty()
    );
}

fn drag(model: &mut BrowserPaneModel, from: (f64, f64), to: (f64, f64)) -> Vec<BrowserPaneCommand> {
    let mut commands = input(
        model,
        mouse(
            BrowserMouseKind::Press,
            BrowserMouseButton::Left,
            from.0,
            from.1,
        ),
    );
    commands.extend(input(
        model,
        mouse(BrowserMouseKind::Move, BrowserMouseButton::Left, to.0, to.1),
    ));
    commands.extend(input(
        model,
        mouse(
            BrowserMouseKind::Release,
            BrowserMouseButton::Left,
            to.0,
            to.1,
        ),
    ));
    commands
}

fn escape() -> BrowserPaneInput {
    BrowserPaneInput::Page {
        input: BrowserInput::Key {
            event: BrowserKeyKind::Down,
            key: "Escape".to_owned(),
            code: "Escape".to_owned(),
            text: None,
            key_code: Some(27),
            modifiers: 0,
        },
    }
}

fn region_chip(command: &BrowserPaneCommand) -> (&str, crate::context_chips::PageRect, &str, bool) {
    match command {
        BrowserPaneCommand::AttachPageChip(PageChipInput {
            context: crate::context_chips::PageContext::Region { url, rect, note },
            crop,
        }) => (url.as_str(), *rect, note.as_str(), crop.is_some()),
        other => panic!("not a region chip: {other:?}"),
    }
}

#[test]
fn annotating_a_streamed_page_drags_out_regions_and_attaches_each_with_its_crop() {
    let (mut model, _, a, _) = shown();
    assert!(input(&mut model, BrowserPaneInput::ToggleAnnotator).is_empty());
    assert!(model.view().annotator.is_none(), "no stream yet");
    attached(&mut model);
    assert_eq!(model.view().annotate_label, "Annotate regions of the page");
    assert!(input(&mut model, BrowserPaneInput::ToggleAnnotator).is_empty());
    let annotator = model.view().annotator.expect("annotating");
    assert_eq!(annotator.hint, "Drag over the page to mark a region");
    assert_eq!(annotator.added_label, None);
    assert!(annotator.note.is_none());

    // A drag is the annotator's, not the page's: drawn while it goes, then waiting for its note.
    assert!(
        input(
            &mut model,
            mouse(
                BrowserMouseKind::Press,
                BrowserMouseButton::Left,
                300.0,
                200.0
            )
        )
        .is_empty()
    );
    assert!(
        input(
            &mut model,
            mouse(
                BrowserMouseKind::Move,
                BrowserMouseButton::Left,
                100.0,
                120.0
            )
        )
        .is_empty()
    );
    let drawing = model.view().annotator.and_then(|a| a.drawing);
    assert_eq!(
        drawing,
        Some(BrowserViewRect {
            x: 100.0,
            y: 120.0,
            width: 200.0,
            height: 80.0
        })
    );
    assert!(model.view().annotator.and_then(|a| a.note).is_none());
    assert!(
        input(
            &mut model,
            mouse(
                BrowserMouseKind::Release,
                BrowserMouseButton::Left,
                100.0,
                120.0
            )
        )
        .is_empty()
    );
    let note = model
        .view()
        .annotator
        .and_then(|a| a.note)
        .expect("its note");
    assert_eq!(note.title, "Region 1 \u{b7} 200 \u{d7} 80");
    // Below the region.
    assert_eq!(note.at, Some(BrowserViewPoint { x: 100.0, y: 208.0 }));
    assert_eq!(note.focus, 1);

    // The wheel waits while a region waits for its note.
    let wheel = BrowserPaneInput::Page {
        input: BrowserInput::Wheel {
            x: 5.0,
            y: 5.0,
            delta_x: 0.0,
            delta_y: 40.0,
            modifiers: 0,
        },
    };
    assert!(input(&mut model, wheel.clone()).is_empty());

    input(
        &mut model,
        BrowserPaneInput::SetAnnotationNote {
            text: "Bigger".to_owned(),
        },
    );
    assert_eq!(
        input(&mut model, BrowserPaneInput::AddAnnotation),
        vec![BrowserPaneCommand::Capture {
            tab_id: a.id,
            viewport: PANE,
            x: 100.0,
            y: 120.0,
            width: 200.0,
            height: 80.0,
        }]
    );
    let annotator = model.view().annotator.expect("still annotating");
    assert_eq!(annotator.added_label.as_deref(), Some("1 added"));
    assert_eq!(annotator.outlines.len(), 1);
    assert!(annotator.note.is_none() && annotator.drawing.is_none());

    // The crop comes back: the chip goes to the composer.
    let attached_chip = model.update(BrowserPaneEvent::CaptureAnswered {
        tab_id: a.id,
        answer: Ok(BrowserCaptured {
            url: "https://a.example/".to_owned(),
            x: 100,
            y: 1_120,
            width: 200,
            height: 80,
            crop: Some(base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                b"png",
            )),
        }),
    });
    assert_eq!(attached_chip.len(), 1);
    let (url, rect, note, crop) = region_chip(&attached_chip[0]);
    assert_eq!(url, "https://a.example/");
    assert_eq!(
        rect,
        crate::context_chips::PageRect {
            x: 100,
            y: 1_120,
            width: 200,
            height: 80
        }
    );
    assert_eq!((note, crop), ("Bigger", true));

    // A second one, whose crop fails: still attached, without one, and the pane says why.
    drag(&mut model, (10.0, 10.0), (60.0, 50.0));
    assert_eq!(
        model.view().annotator.and_then(|a| a.note).map(|n| n.title),
        Some("Region 2 \u{b7} 50 \u{d7} 40".to_owned())
    );
    assert_eq!(input(&mut model, BrowserPaneInput::AddAnnotation).len(), 1);
    // The page scrolls again: the outlines would be in the wrong place.
    assert!(matches!(
        input(&mut model, wheel).as_slice(),
        [BrowserPaneCommand::Input { .. }]
    ));
    assert!(
        model
            .view()
            .annotator
            .is_some_and(|a| a.outlines.is_empty())
    );
    let failed = model.update(BrowserPaneEvent::CaptureAnswered {
        tab_id: a.id,
        answer: Err("gone".to_owned()),
    });
    let (url, _, note, crop) = region_chip(&failed[0]);
    assert_eq!((url, note, crop), ("https://a.example/", "", false));
    assert_eq!(
        model.view().error.as_deref(),
        Some("The region could not be captured: gone")
    );

    // A click draws nothing.
    drag(&mut model, (10.0, 10.0), (12.0, 11.0));
    assert!(model.view().annotator.and_then(|a| a.note).is_none());
}

#[test]
fn esc_discards_the_waiting_region_then_ends_and_done_adds_it() {
    let (mut model, _, a, _) = shown();
    attached(&mut model);
    input(&mut model, BrowserPaneInput::ToggleAnnotator);
    drag(&mut model, (10.0, 10.0), (110.0, 110.0));
    assert!(input(&mut model, escape()).is_empty());
    let annotator = model.view().annotator.expect("still annotating");
    assert!(annotator.note.is_none() && annotator.drawing.is_none());
    assert!(input(&mut model, escape()).is_empty());
    assert!(model.view().annotator.is_none());

    // Done adds the region still waiting for its note.
    input(&mut model, BrowserPaneInput::ToggleAnnotator);
    drag(&mut model, (10.0, 10.0), (110.0, 110.0));
    let done = input(&mut model, BrowserPaneInput::ToggleAnnotator);
    assert!(matches!(
        done.as_slice(),
        [BrowserPaneCommand::Capture { tab_id, .. }] if *tab_id == a.id
    ));
    assert!(model.view().annotator.is_none());
    // Its crop still lands after Done.
    let chip = model.update(BrowserPaneEvent::CaptureAnswered {
        tab_id: a.id,
        answer: Err("gone".to_owned()),
    });
    assert_eq!(chip.len(), 1);

    // The picker and the annotator take turns.
    input(&mut model, BrowserPaneInput::ToggleAnnotator);
    input(&mut model, BrowserPaneInput::TogglePicker);
    let view = model.view();
    assert!(view.annotator.is_none() && view.picker.is_some());
    input(&mut model, BrowserPaneInput::ToggleAnnotator);
    let view = model.view();
    assert!(view.annotator.is_some() && view.picker.is_none());
}

#[test]
fn annotating_ends_on_another_tab_or_a_navigation() {
    let (mut model, _, _, b) = shown();
    attached(&mut model);
    input(&mut model, BrowserPaneInput::ToggleAnnotator);
    drag(&mut model, (10.0, 10.0), (110.0, 110.0));
    input(
        &mut model,
        BrowserPaneInput::SelectTab {
            tab_id: b.id.to_string(),
        },
    );
    assert!(model.view().annotator.is_none());
    // Nothing was added, so nothing waits for a crop.
    model.update(BrowserPaneEvent::Stream {
        generation: 2,
        item: BrowserTabStream::Attached { viewer: 2 },
    });
    input(&mut model, BrowserPaneInput::ToggleAnnotator);
    assert!(model.view().annotator.is_some());
    model.update(BrowserPaneEvent::Stream {
        generation: 2,
        item: BrowserTabStream::State {
            url: "https://b.example/next".to_owned(),
            title: "Next".to_owned(),
            live: BrowserTabLive::default(),
        },
    });
    assert!(model.view().annotator.is_none());
}

#[test]
fn a_native_page_draws_its_regions_and_the_webview_snapshots_each() {
    let (mut model, _, dev, _) = shown_native();
    assert!(model.view().can_pick);
    input(&mut model, BrowserPaneInput::ToggleAnnotator);
    let last = |model: &BrowserPaneModel| {
        model
            .view()
            .native_requests
            .last()
            .map(|request| request.action.clone())
    };
    assert_eq!(
        last(&model),
        Some(BrowserNativeAction::Annotate { on: true })
    );

    let region = r#"{"url":"http://localhost:3000/","x":20,"y":30,"width":200,"height":100,"docX":20,"docY":530}"#;
    input(
        &mut model,
        BrowserPaneInput::NativeAnnotated {
            tab_id: dev.id.to_string(),
            answer: region.to_owned(),
        },
    );
    let annotator = model.view().annotator.expect("annotating");
    assert!(annotator.drawing.is_none(), "the page draws its own");
    let note = annotator.note.expect("its note");
    assert_eq!(note.at, None, "in the row, as nothing covers the webview");
    assert_eq!(note.title, "Region 1 \u{b7} 200 \u{d7} 100");

    input(
        &mut model,
        BrowserPaneInput::SetAnnotationNote {
            text: "Align".to_owned(),
        },
    );
    assert!(input(&mut model, BrowserPaneInput::AddAnnotation).is_empty());
    let requests = model.view().native_requests;
    let actions: Vec<&BrowserNativeAction> = requests
        .iter()
        .rev()
        .take(2)
        .rev()
        .map(|request| &request.action)
        .collect();
    assert_eq!(
        actions,
        [
            &BrowserNativeAction::Snapshot {
                x: 20.0,
                y: 30.0,
                width: 200.0,
                height: 100.0
            },
            &BrowserNativeAction::AnnotateDraft { keep: true },
        ]
    );
    let chip = input(
        &mut model,
        BrowserPaneInput::NativeSnapshot {
            tab_id: dev.id.to_string(),
            png: Some(b"png".to_vec()),
        },
    );
    let (url, rect, note, crop) = region_chip(&chip[0]);
    assert_eq!((url, note, crop), ("http://localhost:3000/", "Align", true));
    assert_eq!(
        rect,
        crate::context_chips::PageRect {
            x: 20,
            y: 530,
            width: 200,
            height: 100
        }
    );
    // No second answer for it.
    assert!(
        input(
            &mut model,
            BrowserPaneInput::NativeSnapshot {
                tab_id: dev.id.to_string(),
                png: None,
            },
        )
        .is_empty()
    );

    // Esc in the page with nothing waiting ends it, and the script comes out.
    input(
        &mut model,
        BrowserPaneInput::NativeAnnotated {
            tab_id: dev.id.to_string(),
            answer: "null".to_owned(),
        },
    );
    assert!(model.view().annotator.is_none());
    assert_eq!(
        last(&model),
        Some(BrowserNativeAction::Annotate { on: false })
    );
}

fn started() -> BrowserRecordingStarted {
    BrowserRecordingStarted {
        fps: 10,
        show_input: true,
        max_seconds: 120,
    }
}

fn saved(path: &str) -> BrowserRecording {
    BrowserRecording {
        path: path.to_owned(),
        duration_ms: 3_000,
        frames: 9,
        bytes: 40_000,
        width: 800,
        height: 600,
    }
}

#[test]
fn recording_needs_an_attached_stream_then_records_until_stop_and_attaches_the_file() {
    let (mut model, chat, a, _) = shown();
    assert!(!model.view().can_record, "not before the stream attaches");
    assert!(input(&mut model, BrowserPaneInput::ToggleRecording).is_empty());
    attached(&mut model);
    let view = model.view();
    assert!(view.can_record);
    assert_eq!(view.record_label, RECORD_LABEL);

    assert_eq!(
        input(&mut model, BrowserPaneInput::ToggleRecording),
        vec![BrowserPaneCommand::RecordStart { tab_id: a.id }]
    );
    let starting = model.view();
    assert!(!starting.can_record);
    let row = starting
        .recorder
        .as_ref()
        .map(|r| (r.on, r.status.as_str()));
    assert_eq!(row, Some((false, "Starting the recording\u{2026}")));
    // Stop while it starts: nothing yet, then it stops as soon as it has started.
    assert!(input(&mut model, BrowserPaneInput::ToggleRecording).is_empty());
    assert_eq!(
        model.update(BrowserPaneEvent::RecordStarted {
            tab_id: a.id,
            at_ms: 1_000,
            answer: Ok(started()),
        }),
        vec![BrowserPaneCommand::RecordStop { tab_id: a.id }]
    );
    let Some(saving) = model.view().recorder else {
        panic!("the recording row shows");
    };
    assert!(!saving.on);
    assert_eq!(saving.status, "Saving the recording\u{2026}");
    let attached_file = model.update(BrowserPaneEvent::RecordStopped {
        tab_id: a.id,
        answer: Ok(saved("/data/chats/x/recordings/recording-1.gif")),
    });
    assert_eq!(
        attached_file,
        vec![BrowserPaneCommand::AttachRecording {
            chat_id: chat,
            path: "/data/chats/x/recordings/recording-1.gif".to_owned(),
        }]
    );
    assert!(model.view().recorder.is_none());
    assert!(model.view().can_record);
}

#[test]
fn a_started_recording_counts_from_its_start_and_stop_saves_it() {
    let (mut model, _, a, _) = shown();
    attached(&mut model);
    input(&mut model, BrowserPaneInput::ToggleRecording);
    model.update(BrowserPaneEvent::RecordStarted {
        tab_id: a.id,
        at_ms: 5_000,
        answer: Ok(started()),
    });
    let Some(on) = model.view().recorder else {
        panic!("the recording row shows");
    };
    assert!(on.on);
    assert_eq!(on.started_at_ms, Some(5_000));
    assert_eq!(on.max_seconds, 120);
    assert_eq!(
        on.detail.as_deref(),
        Some("10 fps \u{b7} keys and clicks shown")
    );
    assert_eq!(on.stop_label.as_deref(), Some("Stop"));
    // Input still goes to the page while recording.
    assert!(matches!(
        input(
            &mut model,
            mouse(
                BrowserMouseKind::Press,
                BrowserMouseButton::Left,
                10.0,
                10.0
            )
        )
        .as_slice(),
        [BrowserPaneCommand::Input { .. }]
    ));

    assert_eq!(
        input(&mut model, BrowserPaneInput::RecordingLimitReached),
        vec![BrowserPaneCommand::RecordStop { tab_id: a.id }]
    );
    assert!(input(&mut model, BrowserPaneInput::ToggleRecording).is_empty());
    let failed = model.update(BrowserPaneEvent::RecordStopped {
        tab_id: a.id,
        answer: Err("disk full".to_owned()),
    });
    assert!(failed.is_empty());
    assert_eq!(
        model.view().error.as_deref(),
        Some("The recording could not be saved: disk full")
    );
}

#[test]
fn a_recording_that_cannot_start_says_why() {
    let (mut model, _, a, _) = shown();
    attached(&mut model);
    input(&mut model, BrowserPaneInput::ToggleRecording);
    model.update(BrowserPaneEvent::RecordStarted {
        tab_id: a.id,
        at_ms: 0,
        answer: Err("the tab is already being recorded".to_owned()),
    });
    assert!(model.view().recorder.is_none());
    assert_eq!(
        model.view().error.as_deref(),
        Some("The recording could not start: the tab is already being recorded")
    );
}

#[test]
fn another_tab_or_another_thread_stops_the_recording_and_its_file_still_goes_to_its_thread() {
    let (mut model, chat, a, b) = shown();
    attached(&mut model);
    input(&mut model, BrowserPaneInput::ToggleRecording);
    model.update(BrowserPaneEvent::RecordStarted {
        tab_id: a.id,
        at_ms: 0,
        answer: Ok(started()),
    });
    let switched = input(
        &mut model,
        BrowserPaneInput::SelectTab {
            tab_id: b.id.to_string(),
        },
    );
    assert!(switched.contains(&BrowserPaneCommand::RecordStop { tab_id: a.id }));
    assert!(!model.view().can_record, "until the file is saved");
    model.update(BrowserPaneEvent::RecordStopped {
        tab_id: a.id,
        answer: Ok(saved("/r.gif")),
    });

    // Recording `b`, the pane moves to another thread: it stops, and the file still goes to
    // this thread's composer.
    model.update(BrowserPaneEvent::Stream {
        generation: 2,
        item: BrowserTabStream::Attached { viewer: 2 },
    });
    input(&mut model, BrowserPaneInput::ToggleRecording);
    model.update(BrowserPaneEvent::RecordStarted {
        tab_id: b.id,
        at_ms: 0,
        answer: Ok(started()),
    });
    let moved = model.retarget(Some(ChatId::new_v7()));
    assert!(moved.contains(&BrowserPaneCommand::RecordStop { tab_id: b.id }));
    assert_eq!(
        model.update(BrowserPaneEvent::RecordStopped {
            tab_id: b.id,
            answer: Ok(saved("/b.gif")),
        }),
        vec![BrowserPaneCommand::AttachRecording {
            chat_id: chat,
            path: "/b.gif".to_owned(),
        }]
    );
}

#[test]
fn a_native_tab_cannot_be_recorded() {
    let (model, _, _, _) = shown_native();
    let view = model.view();
    assert!(view.native);
    assert!(!view.can_record);
    assert_eq!(view.record_label, RECORD_NATIVE_LABEL);
}

#[test]
fn elapsed_time_shows_minutes_and_seconds() {
    assert_eq!(elapsed_label(0), "0:00");
    assert_eq!(elapsed_label(7_900), "0:07");
    assert_eq!(elapsed_label(90_000), "1:30");
    assert_eq!(elapsed_label(-5), "0:00");
}

#[test]
fn a_preview_is_found_in_the_tab_that_shows_it() {
    let chat = ChatId::new_v7();
    let found = |open: &[&str], url: &str| {
        let tabs: Vec<BrowserTab> = open.iter().map(|url| tab(chat, url, false)).collect();
        let id = tab_showing(&tabs, url)?;
        tabs.iter().position(|tab| tab.id == id)
    };
    let root = "http://localhost:3000";
    assert_eq!(found(&["http://localhost:3000/"], root), Some(0));
    assert_eq!(
        found(&["http://localhost:3000/login?next=/"], root),
        Some(0)
    );
    assert_eq!(
        found(
            &["http://localhost:3000/docs", "http://localhost:3000/"],
            root
        ),
        Some(1),
        "the address itself first"
    );
    assert_eq!(found(&[root], "http://0.0.0.0:3000/"), Some(0));
    for other in [
        "http://localhost:3001/",
        "https://localhost:3000/",
        "http://localhost:30001/",
        "",
    ] {
        assert_eq!(found(&[other], root), None, "{other}");
    }
    let docs = "http://localhost:3000/docs";
    assert_eq!(found(&["http://localhost:3000/docs/intro"], docs), Some(0));
    assert_eq!(
        found(
            &["http://localhost:3000/", "http://localhost:3000/docs2"],
            docs
        ),
        None
    );
}

#[test]
fn a_revealed_tab_is_selected_and_loaded_again_only_for_a_fresh_start() {
    let (mut model, chat, mut a, mut b) = shown();
    assert_eq!(
        input(
            &mut model,
            BrowserPaneInput::RevealUrl {
                url: "http://localhost:3000".to_owned(),
                reload: true,
            },
        ),
        vec![BrowserPaneCommand::Reveal {
            chat_id: chat,
            url: "http://localhost:3000".to_owned(),
            reload: true,
        }]
    );
    a.selected = false;
    b.selected = true;
    let mut revealed = |chat_id, reload| {
        model.update(BrowserPaneEvent::Revealed {
            tabs: BrowserTabs {
                chat_id,
                tabs: vec![a.clone(), b.clone()],
            },
            reload,
        })
    };
    assert!(
        revealed(ChatId::new_v7(), true).is_empty(),
        "another thread"
    );
    let stream = BrowserPaneCommand::Stream {
        tab_id: b.id,
        generation: 2,
        viewport: PANE,
    };
    assert_eq!(revealed(chat, false), vec![stream]);
    assert_eq!(
        revealed(chat, true),
        vec![BrowserPaneCommand::Navigate {
            tab_id: b.id,
            url: b.url.clone(),
        }]
    );
}
