use ot_client::{BrowserMouseButton, BrowserMouseKind};

use super::*;

const PANE: BrowserViewport = BrowserViewport {
    width: 800.0,
    height: 600.0,
    scale: 2.0,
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
