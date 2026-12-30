use ot_client::domain::{BrowserTabId, ChatId};
use ot_client::{BrowserTab, BrowserTabs, TerminalEvent, TerminalId};

use super::{CommandPage, host_of, shell_name};
use crate::app::{App, AppConfig, Event, Intent, Route, ScreenView, WindowTabInput};
use crate::browser_pane::BrowserPaneCommand;
use crate::chat_changes::{SidePane, ThreadPane};
use crate::connection::ConnectionEvent;
use crate::effect::Effect;
use crate::toasts::ToastView;
use crate::window_group::WindowEvent;
use crate::{WidthClass, terminal};

const HERE: &str = "01a2344c-9c46-7d8e-8b63-3a266532109f";
const ELSEWHERE: &str = "01a2344c-9c46-7d8e-8b63-3a26653210aa";

fn app() -> App {
    let mut app = App::new(AppConfig::default(), None, 0);
    app.update(Event::Connection(ConnectionEvent::Connected));
    app
}

fn open(app: &mut App, chat: &str) {
    app.update(Event::Intent(Intent::OpenChat {
        chat_id: Some(chat.to_owned()),
    }));
}

fn page_in(chat: &str, terminal: &str, url: &str) -> CommandPage {
    CommandPage {
        terminal_id: TerminalId(terminal.to_owned()),
        chat_id: chat.parse().expect("a chat id"),
        tab_id: BrowserTabId::new_v7(),
        url: url.to_owned(),
    }
}

/// The thread's tabs with `pages`, the last one selected, as otd leaves them.
fn tabs_of(pages: &[&CommandPage]) -> BrowserTabs {
    BrowserTabs {
        chat_id: pages[0].chat_id,
        tabs: pages
            .iter()
            .enumerate()
            .map(|(at, page)| BrowserTab {
                id: page.tab_id,
                chat_id: page.chat_id,
                url: page.url.clone(),
                title: String::new(),
                selected: at + 1 == pages.len(),
                live: None,
            })
            .collect(),
    }
}

/// The window is told of `page`, asks for the tabs, and gets `tabs`.
fn told(app: &mut App, page: &CommandPage, tabs: Option<BrowserTabs>) -> Vec<Effect> {
    let find = Effect::FindCommandPage {
        page: page.clone(),
        asked: false,
    };
    let effects = app.update(Event::Window(WindowEvent::CommandPage(page.clone())));
    assert!(effects.contains(&find), "{effects:?}");
    app.update(Event::CommandPageFound {
        page: page.clone(),
        asked: false,
        tabs,
    })
}

fn chat_on_screen(app: &App) -> Option<(Option<String>, ThreadPane)> {
    let chat = match app.view().screen {
        ScreenView::Chat { view, .. } => Some(view),
        ScreenView::ChatList { selected, .. } => selected,
        _ => None,
    };
    chat.map(|view| (view.chat_id, view.changes.pane))
}

fn toasts(app: &App) -> Vec<ToastView> {
    app.view().toasts
}

#[test]
fn a_page_of_the_thread_on_screen_shows_beside_the_chat() {
    let mut app = app();
    open(&mut app, HERE);
    let page = page_in(HERE, "t", "https://github.com/login/device");
    told(&mut app, &page, Some(tabs_of(&[&page])));
    assert_eq!(
        chat_on_screen(&app),
        Some((Some(HERE.to_owned()), SidePane::Browser.split()))
    );
    let selected = app
        .browser_pane_view(Some(HERE))
        .tabs
        .into_iter()
        .find(|tab| tab.selected);
    assert_eq!(selected.map(|tab| tab.id), Some(page.tab_id.to_string()));
    assert!(toasts(&app).is_empty());
}

#[test]
fn a_page_of_another_thread_leaves_the_screen_and_offers_open() {
    let mut app = app();
    open(&mut app, HERE);
    let page = page_in(ELSEWHERE, "t", "https://github.com/login/device");
    told(&mut app, &page, Some(tabs_of(&[&page])));
    let here = Some((Some(HERE.to_owned()), ThreadPane::Chat));
    assert_eq!(chat_on_screen(&app), here);
    let shown = toasts(&app);
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].title, "A terminal opened github.com");
    assert_eq!(shown[0].actions[0].label, "Open");

    // Open: that thread, its Browser pane, and the page's tab even if another was selected since.
    let effects = app.update(Event::Intent(Intent::ToastAction {
        toast_id: shown[0].id,
        action_id: shown[0].actions[0].id,
    }));
    let there = Some((Some(ELSEWHERE.to_owned()), SidePane::Browser.split()));
    assert_eq!(chat_on_screen(&app), there);
    assert!(effects.contains(&Effect::FindCommandPage {
        page: page.clone(),
        asked: true
    }));
    let later = page_in(ELSEWHERE, "t", "https://example.com/");
    let effects = app.update(Event::CommandPageFound {
        page: page.clone(),
        asked: true,
        tabs: Some(tabs_of(&[&page, &later])),
    });
    let select = Effect::BrowserPane(BrowserPaneCommand::Select {
        tab_id: page.tab_id,
    });
    assert!(effects.contains(&select), "{effects:?}");
    assert!(toasts(&app).is_empty());
}

#[test]
fn a_phone_always_gets_the_toast() {
    let mut app = app();
    app.update(Event::Intent(Intent::SetWidthClass {
        width: WidthClass::Narrow,
    }));
    open(&mut app, HERE);
    let page = page_in(HERE, "t", "http://localhost:5173/");
    told(&mut app, &page, Some(tabs_of(&[&page])));
    assert_eq!(
        chat_on_screen(&app),
        Some((Some(HERE.to_owned()), ThreadPane::Chat))
    );
    assert_eq!(toasts(&app)[0].title, "A terminal opened localhost:5173");
}

#[test]
fn a_page_already_closed_does_nothing() {
    let mut app = app();
    open(&mut app, HERE);
    let kept = page_in(HERE, "t", "https://a.example/");
    let closed = page_in(HERE, "t", "https://b.example/");
    for tabs in [Some(tabs_of(&[&kept])), None] {
        told(&mut app, &closed, tabs);
        assert_eq!(
            chat_on_screen(&app),
            Some((Some(HERE.to_owned()), ThreadPane::Chat))
        );
        assert!(toasts(&app).is_empty());
    }
}

#[test]
fn pages_in_a_row_from_one_terminal_make_one_toast() {
    let mut app = app();
    let first = page_in(ELSEWHERE, "t", "https://a.example/");
    let second = page_in(ELSEWHERE, "t", "https://b.example/");
    let other = page_in(ELSEWHERE, "u", "https://c.example/");
    told(&mut app, &first, Some(tabs_of(&[&first])));
    told(&mut app, &second, Some(tabs_of(&[&first, &second])));
    assert_eq!(toasts(&app).len(), 1);
    assert_eq!(toasts(&app)[0].title, "A terminal opened b.example");
    told(&mut app, &other, Some(tabs_of(&[&first, &second, &other])));
    assert_eq!(toasts(&app).len(), 2, "another terminal has its own");
}

#[test]
fn the_daemons_event_is_routed_once_by_the_driver() {
    let mut app = app();
    let generation = app
        .update(Event::StatusSubscribed)
        .into_iter()
        .find_map(|effect| match effect {
            Effect::SubscribeTerminals { generation, .. } => Some(generation),
            _ => None,
        })
        .expect("the terminals followed");
    let page = page_in(HERE, "t", "https://a.example/");
    let effects = app.update(Event::Terminal(terminal::Event::Changed {
        generation,
        event: TerminalEvent::OpenedUrl {
            id: page.terminal_id.clone(),
            chat_id: page.chat_id,
            tab_id: page.tab_id,
            url: page.url.clone(),
        },
    }));
    assert!(
        effects.contains(&Effect::RouteCommandPage(page)),
        "{effects:?}"
    );
}

#[test]
fn a_shell_goes_with_the_thread_on_screen() {
    let mut app = app();
    let opened_from = |app: &mut App| {
        app.update(Event::Intent(Intent::NewTerminal))
            .into_iter()
            .find_map(|effect| match effect {
                Effect::OpenTerminal { chat_id, .. } => Some(chat_id),
                _ => None,
            })
            .expect("a shell")
    };
    open(&mut app, HERE);
    let here: ChatId = HERE.parse().expect("a chat id");
    assert_eq!(opened_from(&mut app), Some(here));
    // A draft has no id yet, and Plans no thread.
    app.update(Event::Intent(Intent::OpenChat { chat_id: None }));
    assert_eq!(opened_from(&mut app), None);
    app.update(Event::Intent(Intent::WindowTab {
        input: WindowTabInput::SelectAt { position: 1 },
    }));
    app.tab.stack = vec![Route::Plans];
    assert_eq!(opened_from(&mut app), None);
}

#[test]
fn a_shell_is_named_by_its_program_and_folder_not_its_live_title() {
    let mut shell = ot_client::TerminalSummary {
        id: TerminalId("t".to_owned()),
        kind: ot_client::TerminalKind::Shell,
        title: "gh auth login --web".to_owned(),
        action_id: None,
        checkout_id: Some(ot_client::domain::CheckoutId::new_v7()),
        chat_id: None,
        command: "/bin/zsh".to_owned(),
        cwd: "/work/apex".to_owned(),
        started_at: ot_client::domain::UnixMillis::now(),
        status: ot_client::TerminalStatus::Running,
        busy: true,
        program: None,
        urls: Vec::new(),
        preview_url: None,
        preview_ready: false,
    };
    assert_eq!(shell_name(&shell), "zsh · apex");
    shell.checkout_id = None;
    assert_eq!(shell_name(&shell), "zsh · ~");
}

#[test]
fn a_page_is_named_by_its_host() {
    assert_eq!(host_of("https://github.com/login?x=1"), "github.com");
    assert_eq!(host_of("http://localhost:5173"), "localhost:5173");
    assert_eq!(host_of("https://github.com@evil.example/"), "evil.example");
    assert_eq!(host_of("https:///"), "a page");
}
