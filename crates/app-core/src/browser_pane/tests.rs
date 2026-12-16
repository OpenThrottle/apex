use ot_client::{BrowserMouseButton, BrowserMouseKind};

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
