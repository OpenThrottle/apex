use ot_client::domain::{
    ChatAccess, ChatAttention, ChatId, ChatListItem, Checkout, CheckoutId, CheckoutKind,
    DriverCapabilities, ModelOption, OpenedLinkTarget, Repository, RepositoryId,
    RepositoryPullRequest, RepositoryPullRequestState, UnixMillis,
};
use ot_client::{ComposerDraft, ComposerDraftTarget, NewWorktree, TurnSettings};

use crate::app::{App, AppConfig, Event, Intent, WindowTabInput};
use crate::catalog;
use crate::client::{ClientFailure, FailureKind};
use crate::composer::{self, ComposerView, LinkPullTone};
use crate::connection::ConnectionEvent;
use crate::conversation;
use crate::effect::Effect;

const PROMPT: &str = "openthrottle://new?prompt=fix+the+flaky+test&repo=OpenThrottle/apex&provider=codex&model=gpt-5";

struct Setup {
    app: App,
    primary: CheckoutId,
}

fn model(id: &str, default: bool) -> ModelOption {
    ModelOption {
        id: id.to_owned(),
        name: id.to_uppercase(),
        is_default: default,
        context_window: None,
        removed: false,
    }
}

fn driver(id: &str, name: &str, models: Vec<ModelOption>) -> DriverCapabilities {
    DriverCapabilities {
        id: id.to_owned(),
        name: name.to_owned(),
        models,
        efforts: vec!["high".to_owned()],
        default_effort: "high".to_owned(),
        access_modes: ChatAccess::ALL.to_vec(),
        max_targets: 3,
        target_required: false,
        fork: false,
        permission_prompts: false,
        steer: false,
        native_compact: true,
        allowed_commands: false,
        hide_skills: false,
        no_tools: false,
        mcp: true,
        images: false,
        native_subagents: false,
    }
}

fn repository(name: &str, remote: Option<&str>) -> Repository {
    Repository {
        id: RepositoryId::new_v7(),
        name: name.to_owned(),
        remote_url: remote.map(str::to_owned),
        default_branch: Some("main".to_owned()),
        created_at: UnixMillis(1),
        updated_at: UnixMillis(1),
        archived_at: None,
    }
}

fn primary(repository_id: RepositoryId, name: &str) -> Checkout {
    Checkout {
        id: CheckoutId::new_v7(),
        repository_id,
        kind: CheckoutKind::Primary,
        path: format!("/work/{name}"),
        branch: Some("main".to_owned()),
        display_name: name.to_owned(),
        foreign_skill_injection_enabled: false,
        managed: false,
        busy: false,
        missing_since: None,
        created_at: UnixMillis(0),
        updated_at: UnixMillis(0),
    }
}

/// A connected app that knows apex (and another repository, so nothing is the only one), two
/// `tools` repositories, and Claude Code and Codex.
fn setup() -> Setup {
    let mut app = App::new(AppConfig::default(), None, 0);
    app.update(Event::Connection(ConnectionEvent::Connected));
    let apex = repository("apex", Some("https://github.com/OpenThrottle/apex"));
    let other = repository("other", None);
    let tools_a = repository("tools", None);
    let tools_b = repository("Tools", Some("https://github.com/b/tools-b"));
    let repositories = vec![
        apex.clone(),
        other.clone(),
        tools_a.clone(),
        tools_b.clone(),
    ];
    let checkouts = vec![
        primary(apex.id, "apex"),
        primary(other.id, "other"),
        primary(tools_a.id, "tools-a"),
        primary(tools_b.id, "tools-b"),
    ];
    app.update(Event::Catalog(catalog::Event::Loaded {
        projects: Vec::new(),
        repositories: repositories.clone(),
    }));
    app.update(Event::Composer(composer::Event::SetupLoaded {
        capabilities: vec![
            driver(
                "claude",
                "Claude Code",
                vec![model("opus", true), model("sonnet", false)],
            ),
            driver(
                "codex",
                "Codex",
                vec![model("gpt-5", true), model("o3", false)],
            ),
        ],
        checkouts: checkouts.clone(),
        repositories,
    }));
    Setup {
        app,
        primary: checkouts[0].id,
    }
}

fn intent(app: &mut App, intent: Intent) -> Vec<Effect> {
    app.update(Event::Intent(intent))
}

fn view(app: &App) -> ComposerView {
    app.composer_view(false)
}

fn selected_model(view: &ComposerView) -> Option<String> {
    view.models
        .iter()
        .find(|m| m.selected)
        .map(|m| m.id.clone())
}

fn selected_access(view: &ComposerView) -> Option<ChatAccess> {
    view.access_modes
        .iter()
        .find(|m| m.selected)
        .map(|m| m.access)
}

fn selected_targets(view: &ComposerView) -> Vec<String> {
    view.target_groups
        .iter()
        .flat_map(|g| &g.choices)
        .filter(|c| c.selected)
        .map(|c| c.id.clone())
        .collect()
}

fn tab_count(app: &App) -> usize {
    app.view().open_tabs.tabs.len()
}

fn sends(effects: &[Effect]) -> usize {
    effects
        .iter()
        .filter(|e| matches!(e, Effect::SendChat { .. }))
        .count()
}

fn saved(effects: &[Effect], target: ComposerDraftTarget) -> Option<String> {
    effects.iter().find_map(|e| match e {
        Effect::SaveDraft {
            target: t, text, ..
        } if *t == target => Some(text.clone()),
        _ => None,
    })
}

#[test]
fn a_new_thread_link_clicked_in_the_app_opens_a_new_draft_tab_and_sends_nothing() {
    let Setup {
        mut app, primary, ..
    } = setup();
    let tabs = tab_count(&app);
    let effects = intent(
        &mut app,
        Intent::OpenLink {
            url: PROMPT.to_owned(),
        },
    );
    assert_eq!(tab_count(&app), tabs + 1, "a tab of its own");
    let composer = view(&app);
    assert!(composer.new_thread);
    assert_eq!(composer.draft, "fix the flaky test");
    assert_eq!(composer.driver_id, "codex");
    assert_eq!(selected_model(&composer).as_deref(), Some("gpt-5"));
    assert_eq!(selected_targets(&composer), [primary.to_string()]);
    assert_eq!(
        composer.link_notice,
        ["Opened from a link: check it before sending"]
    );
    assert_eq!(sends(&effects), 0, "{effects:?}");
    assert_eq!(
        saved(&effects, ComposerDraftTarget::Link { slot: 1 }).as_deref(),
        Some("fix the flaky test"),
        "kept by otd like any draft: {effects:?}"
    );
}

#[test]
fn a_new_thread_link_the_system_opens_reaches_the_draft_too() {
    let Setup { mut app, .. } = setup();
    let effects = intent(
        &mut app,
        Intent::OpenOpenedLink {
            url: PROMPT.to_owned(),
        },
    );
    assert_eq!(view(&app).draft, "fix the flaky test");
    assert_eq!(sends(&effects), 0);
    // And by way of `route_opened_link`, as a link that waited for the page defaults does.
    let effects = app.route_opened_link(
        "openthrottle://new?prompt=second".to_owned(),
        OpenedLinkTarget::default(),
    );
    assert_eq!(view(&app).draft, "second");
    assert_eq!(sends(&effects), 0);
}

#[test]
fn a_second_link_opens_a_second_draft_and_leaves_the_first_and_the_typed_one_alone() {
    let Setup { mut app, .. } = setup();
    intent(&mut app, Intent::OpenChat { chat_id: None });
    intent(
        &mut app,
        Intent::SetChatDraft {
            text: "typed by hand".to_owned(),
        },
    );
    let tabs = tab_count(&app);
    intent(
        &mut app,
        Intent::OpenOpenedLink {
            url: "openthrottle://new?prompt=first".to_owned(),
        },
    );
    intent(
        &mut app,
        Intent::OpenOpenedLink {
            url: "openthrottle://new?prompt=second&provider=codex".to_owned(),
        },
    );
    assert_eq!(tab_count(&app), tabs + 2);
    assert_eq!(view(&app).draft, "second");
    assert_eq!(view(&app).driver_id, "codex");
    let at = |app: &mut App, position: u32| {
        intent(
            app,
            Intent::WindowTab {
                input: WindowTabInput::SelectAt { position },
            },
        );
        view(app)
    };
    let tabs = u32::try_from(tabs).expect("tabs");
    let first = at(&mut app, tabs + 1);
    assert_eq!(first.draft, "first");
    assert_eq!(
        first.driver_id, "claude",
        "its own link's driver, not the second's"
    );
    assert_eq!(at(&mut app, tabs).draft, "typed by hand");
    assert!(at(&mut app, tabs).link_notice.is_empty());
    assert_eq!(at(&mut app, tabs + 2).draft, "second");
}

#[test]
fn a_link_draft_starts_with_the_access_and_browser_of_a_new_thread_opened_by_hand() {
    let Setup { mut app, .. } = setup();
    intent(&mut app, Intent::OpenChat { chat_id: None });
    let by_hand = view(&app);
    intent(
        &mut app,
        Intent::OpenLink {
            url: "openthrottle://new?prompt=hi&repo=apex".to_owned(),
        },
    );
    let linked = view(&app);
    assert_eq!(selected_access(&linked), selected_access(&by_hand));
    assert_eq!(selected_access(&linked), Some(ChatAccess::Supervised));
    assert_eq!(linked.access_shield.label, by_hand.access_shield.label);
    assert_eq!(linked.browser.enabled, by_hand.browser.enabled);
    assert!(!linked.browser.enabled);
    assert_eq!(linked.browser_profile, by_hand.browser_profile);
    assert!(linked.attachments.is_empty());
}

#[test]
fn the_notice_names_removed_characters_and_ignored_parameters_until_dismissed() {
    let Setup { mut app, .. } = setup();
    intent(
        &mut app,
        Intent::OpenLink {
            url: "openthrottle://new?prompt=hi%E2%80%8Bthere%E2%80%8B&model=nope".to_owned(),
        },
    );
    assert_eq!(view(&app).draft, "hithere");
    assert_eq!(
        view(&app).link_notice,
        [
            "Opened from a link: check it before sending",
            "Removed 2 hidden characters",
            "Ignored model `nope`: not known",
        ]
    );
    intent(&mut app, Intent::DismissLinkNotice);
    assert!(view(&app).link_notice.is_empty());
}

#[test]
fn a_repo_that_matches_several_opens_the_target_picker() {
    let Setup { mut app, .. } = setup();
    let before = view(&app).targets_open;
    intent(
        &mut app,
        Intent::OpenLink {
            url: "openthrottle://new?prompt=hi&repo=tools".to_owned(),
        },
    );
    let composer = view(&app);
    assert!(composer.targets_open > before);
    assert_eq!(composer.target_filter, "tools");
}

#[test]
fn a_link_that_comes_before_the_setup_waits_for_it() {
    let mut app = App::new(AppConfig::default(), None, 0);
    app.update(Event::Connection(ConnectionEvent::Connected));
    let effects = intent(
        &mut app,
        Intent::OpenOpenedLink {
            url: "openthrottle://new?prompt=later&provider=codex".to_owned(),
        },
    );
    assert!(effects.contains(&Effect::LoadChatSetup), "{effects:?}");
    let tabs = tab_count(&app);
    app.update(Event::Composer(composer::Event::SetupLoaded {
        capabilities: vec![driver("codex", "Codex", vec![model("gpt-5", true)])],
        checkouts: Vec::new(),
        repositories: Vec::new(),
    }));
    assert_eq!(tab_count(&app), tabs + 1);
    assert_eq!(view(&app).draft, "later");
    assert_eq!(view(&app).driver_id, "codex");
}

/// A thread the app has read, with `draft` saved for it in `otd`; the link opened from `open`.
fn thread_link(draft: Option<&str>, in_app: bool) -> (App, ChatId) {
    let Setup { mut app, .. } = setup();
    let chat = crate::chat_list::tests::chat("Flaky test", 1, false);
    let chat_id = chat.id;
    let url = format!("openthrottle://chat/{chat_id}?prompt=and+fix+it");
    let effects = if in_app {
        intent(&mut app, Intent::OpenLink { url })
    } else {
        intent(&mut app, Intent::OpenOpenedLink { url })
    };
    assert_eq!(sends(&effects), 0);
    let generation = effects
        .iter()
        .find_map(|e| match e {
            Effect::LoadConversation {
                before: None,
                generation,
                ..
            } => Some(*generation),
            _ => None,
        })
        .expect("the thread read");
    let target = ComposerDraftTarget::Chat { chat_id };
    assert!(
        effects.contains(&Effect::LoadDraft { target }),
        "{effects:?}"
    );
    app.update(Event::Conversation(conversation::Event::Loaded {
        generation,
        before: None,
        chat: Some(Box::new(ChatListItem {
            detail: Default::default(),
            chat,
            running: false,
            attention: ChatAttention::Idle,
        })),
        page: ot_client::ChatTurnsPage {
            undo_edit: None,
            turns: Vec::new(),
            earlier: None,
            last_event_id: 1,
            agent_sessions: Vec::new(),
            goal: None,
        },
    }));
    assert_eq!(view(&app).draft, "", "nothing before the draft is read");
    let effects = app.update(Event::Composer(composer::Event::DraftLoaded {
        target,
        result: Ok(draft.map(|text| ComposerDraft {
            text: text.to_owned(),
            items: Vec::new(),
            worktree: None,
        })),
    }));
    assert_eq!(sends(&effects), 0);
    (app, chat_id)
}

fn undo(app: &mut App) {
    let (token, _) = app.link_undo.clone().expect("an undo");
    app.undo_link_prompt(token);
}

#[test]
fn a_thread_link_puts_its_prompt_under_the_draft_with_a_blank_line_and_undo_takes_it_back() {
    let (mut app, chat_id) = thread_link(Some("half written"), false);
    let composer = view(&app);
    assert_eq!(composer.draft, "half written\n\nand fix it");
    assert!(!composer.new_thread);
    assert_eq!(
        composer.link_notice,
        ["Opened from a link: check it before sending"]
    );
    let shown = app.view().toasts;
    assert!(
        shown.iter().any(|t| t.title == "Prompt added to the draft"),
        "{shown:?}"
    );
    undo(&mut app);
    assert_eq!(view(&app).draft, "half written");
    assert!(view(&app).link_notice.is_empty());
    let effects = app.update(Event::Intent(Intent::SetChatDraft {
        text: "half written".to_owned(),
    }));
    assert_eq!(sends(&effects), 0);
    assert_eq!(
        app.composer.draft(),
        "half written",
        "thread {chat_id} keeps its draft"
    );
}

#[test]
fn a_thread_link_fills_an_empty_draft_and_undo_empties_it() {
    let (mut app, _) = thread_link(None, true);
    assert_eq!(view(&app).draft, "and fix it");
    undo(&mut app);
    assert_eq!(view(&app).draft, "");
}

#[test]
fn undo_leaves_a_draft_typed_in_since() {
    let (mut app, _) = thread_link(Some("half written"), false);
    intent(
        &mut app,
        Intent::SetChatDraft {
            text: "rewritten".to_owned(),
        },
    );
    undo(&mut app);
    assert_eq!(view(&app).draft, "rewritten");
}

#[test]
fn an_archived_threads_link_adds_nothing() {
    let Setup { mut app, .. } = setup();
    let mut chat = crate::chat_list::tests::chat("Old", 1, false);
    chat.archived_at = Some(UnixMillis(2));
    let chat_id = chat.id;
    let effects = intent(
        &mut app,
        Intent::OpenOpenedLink {
            url: format!("openthrottle://chat/{chat_id}?prompt=hi"),
        },
    );
    let generation = effects
        .iter()
        .find_map(|e| match e {
            Effect::LoadConversation { generation, .. } => Some(*generation),
            _ => None,
        })
        .expect("the thread read");
    app.update(Event::Conversation(conversation::Event::Loaded {
        generation,
        before: None,
        chat: Some(Box::new(ChatListItem {
            detail: Default::default(),
            chat,
            running: false,
            attention: ChatAttention::Idle,
        })),
        page: ot_client::ChatTurnsPage {
            undo_edit: None,
            turns: Vec::new(),
            earlier: None,
            last_event_id: 1,
            agent_sessions: Vec::new(),
            goal: None,
        },
    }));
    app.update(Event::Composer(composer::Event::DraftLoaded {
        target: ComposerDraftTarget::Chat { chat_id },
        result: Ok(None),
    }));
    assert_eq!(view(&app).draft, "");
    assert!(
        app.view()
            .toasts
            .iter()
            .any(|t| t.title == "Prompt not added"),
    );
}

/// `repo` is apex (github.com/OpenThrottle/apex), `pr` its pull request `number`.
fn pr_link(number: u64) -> String {
    format!("openthrottle://new?prompt=review+it&repo=OpenThrottle/apex&pr={number}")
}

/// A pull request as the fake forge lists it.
fn forge_pull(number: u64, branch: &str, from_fork: bool) -> RepositoryPullRequest {
    RepositoryPullRequest {
        number,
        title: format!("Pull request {number}"),
        state: RepositoryPullRequestState::Open,
        author: Some("alice".to_owned()),
        branch: branch.to_owned(),
        url: format!("https://github.com/OpenThrottle/apex/pull/{number}"),
        created_at: Some("2026-12-15T09:00:00Z".to_owned()),
        from_fork: Some(from_fork),
        ..RepositoryPullRequest::default()
    }
}

/// The repository `setup` registered as apex.
fn apex_id(app: &App) -> RepositoryId {
    app.catalog
        .repositories()
        .iter()
        .find(|r| r.name == "apex")
        .map(|r| r.id)
        .expect("apex")
}

fn forge_answers(
    app: &mut App,
    number: u64,
    result: Result<Vec<RepositoryPullRequest>, ClientFailure>,
) {
    let repository_id = apex_id(app);
    app.update(Event::Composer(composer::Event::PullRequestsFound {
        repository_id,
        query: format!("#{number}"),
        result,
    }));
}

/// The settings of the one `SendChat` among `effects`.
fn sent_settings(effects: &[Effect]) -> TurnSettings {
    let sent: Vec<&TurnSettings> = effects
        .iter()
        .filter_map(|e| match e {
            Effect::SendChat { settings, .. } => Some(settings),
            _ => None,
        })
        .collect();
    let [settings] = sent.as_slice() else {
        panic!("one send: {effects:?}");
    };
    (*settings).clone()
}

fn chip(app: &App) -> Option<(String, LinkPullTone)> {
    view(app).link_pull.map(|chip| (chip.label, chip.tone))
}

#[test]
fn opening_a_pr_link_only_reads_the_pull_request() {
    let Setup { mut app, .. } = setup();
    let effects = intent(&mut app, Intent::OpenOpenedLink { url: pr_link(15) });
    let apex = apex_id(&app);
    let reads: Vec<&Effect> = effects
        .iter()
        .filter(|e| matches!(e, Effect::LoadPullRequests { .. }))
        .collect();
    assert_eq!(
        reads,
        [&Effect::LoadPullRequests {
            repository_id: apex,
            query: "#15".to_owned(),
        }],
        "{effects:?}"
    );
    // Nothing is sent, and no worktree, branch or fetch is asked for: only the read.
    assert_eq!(sends(&effects), 0);
    let asked: Vec<&Effect> = effects
        .iter()
        // The draft's own save has a field for a worktree choice, and there is none.
        .filter(|e| !matches!(e, Effect::SaveDraft { worktree: None, .. }))
        .collect();
    let asked = format!("{asked:?}").to_lowercase();
    for word in ["worktree", "branch", "fetch", "create"] {
        assert!(!asked.contains(word), "{word}: {effects:?}");
    }
    assert_eq!(
        chip(&app),
        Some(("PR #15 · reading…".to_owned(), LinkPullTone::Loading))
    );
    // Once read, the chip names its branch, and still nothing is made.
    forge_answers(
        &mut app,
        15,
        Ok(vec![forge_pull(15, "fix/launch-crash", false)]),
    );
    assert_eq!(
        chip(&app),
        Some((
            "PR #15 · branch `fix/launch-crash`".to_owned(),
            LinkPullTone::Ready
        ))
    );
}

#[test]
fn sending_a_pr_draft_starts_the_thread_in_a_worktree_on_its_head_branch() {
    let Setup { mut app, .. } = setup();
    intent(&mut app, Intent::OpenOpenedLink { url: pr_link(15) });
    // The fake forge's open pull requests, as a `#15` query lists them.
    forge_answers(
        &mut app,
        15,
        Ok(vec![
            forge_pull(15, "fix/launch-crash", false),
            forge_pull(14, "feat/dark-mode", false),
        ]),
    );
    let settings = sent_settings(&intent(&mut app, Intent::SendChat));
    assert_eq!(
        settings.worktree,
        Some(NewWorktree {
            repository_id: apex_id(&app),
            base: Some("refs/pull/15/head".to_owned()),
            branch: Some("fix/launch-crash".to_owned()),
            additional_repositories: Vec::new(),
            prepared: None,
        })
    );
    assert_eq!(settings.targets, None, "the worktree is the target");
}

#[test]
fn a_fork_pr_starts_on_the_forges_pull_ref_without_a_remote_of_its_own() {
    let Setup { mut app, .. } = setup();
    intent(&mut app, Intent::OpenOpenedLink { url: pr_link(11) });
    forge_answers(&mut app, 11, Ok(vec![forge_pull(11, "patch-1", true)]));
    assert_eq!(
        chip(&app),
        Some((
            "PR #11 · from a fork: starting on branch `pr-11`".to_owned(),
            LinkPullTone::Ready
        ))
    );
    let settings = sent_settings(&intent(&mut app, Intent::SendChat));
    assert_eq!(
        settings.worktree,
        Some(NewWorktree {
            repository_id: apex_id(&app),
            base: Some("refs/pull/11/head".to_owned()),
            branch: Some("pr-11".to_owned()),
            additional_repositories: Vec::new(),
            prepared: None,
        })
    );
}

#[test]
fn work_on_pr_opens_a_draft_that_starts_on_the_pull_requests_head() {
    let Setup { mut app, .. } = setup();
    let repository_id = apex_id(&app).to_string();
    intent(
        &mut app,
        Intent::WorkOnPullRequest {
            repository_id,
            number: 15,
        },
    );
    forge_answers(
        &mut app,
        15,
        Ok(vec![forge_pull(15, "fix/launch-crash", false)]),
    );
    assert_eq!(
        chip(&app),
        Some((
            "PR #15 · branch `fix/launch-crash`".to_owned(),
            LinkPullTone::Ready
        ))
    );
    intent(
        &mut app,
        Intent::SetChatDraft {
            text: "Fix the crash".to_owned(),
        },
    );
    let settings = sent_settings(&intent(&mut app, Intent::SendChat));
    assert_eq!(
        settings.worktree.and_then(|w| w.base),
        Some("refs/pull/15/head".to_owned())
    );
}

#[test]
fn an_unreadable_pr_shows_why_and_the_draft_keeps_its_default_target() {
    let Setup {
        mut app, primary, ..
    } = setup();
    intent(&mut app, Intent::OpenOpenedLink { url: pr_link(15) });
    forge_answers(
        &mut app,
        15,
        Err(ClientFailure::new(
            FailureKind::Invalid,
            "invalid input: GitHub is not signed in: run `gh auth login`",
        )),
    );
    assert_eq!(
        chip(&app),
        Some((
            "PR #15 could not be read: GitHub is not signed in: run `gh auth login`. Starting on \
             the default branch"
                .to_owned(),
            LinkPullTone::Warning
        ))
    );
    let settings = sent_settings(&intent(&mut app, Intent::SendChat));
    assert_eq!(settings.worktree, None);
    assert_eq!(settings.targets, Some(vec![primary]));

    // A number the forge does not have is not found.
    intent(&mut app, Intent::OpenOpenedLink { url: pr_link(99) });
    forge_answers(
        &mut app,
        99,
        Ok(vec![forge_pull(15, "fix/launch-crash", false)]),
    );
    assert_eq!(
        chip(&app).map(|(label, _)| label).as_deref(),
        Some("PR #99 could not be read: not found. Starting on the default branch")
    );
}

#[test]
fn removing_the_chip_before_sending_starts_on_the_default_target() {
    let Setup {
        mut app, primary, ..
    } = setup();
    intent(&mut app, Intent::OpenOpenedLink { url: pr_link(15) });
    forge_answers(
        &mut app,
        15,
        Ok(vec![forge_pull(15, "fix/launch-crash", false)]),
    );
    intent(&mut app, Intent::RemoveLinkPullRequest);
    assert_eq!(chip(&app), None);
    let settings = sent_settings(&intent(&mut app, Intent::SendChat));
    assert_eq!(settings.worktree, None);
    assert_eq!(settings.targets, Some(vec![primary]));
}

#[test]
fn a_pr_chip_belongs_to_its_own_link_draft() {
    let Setup { mut app, .. } = setup();
    intent(&mut app, Intent::OpenOpenedLink { url: pr_link(15) });
    forge_answers(
        &mut app,
        15,
        Ok(vec![forge_pull(15, "fix/launch-crash", false)]),
    );
    // A second link without `pr` has no chip; the first draft keeps its own.
    intent(
        &mut app,
        Intent::OpenOpenedLink {
            url: "openthrottle://new?prompt=other".to_owned(),
        },
    );
    assert_eq!(chip(&app), None);
    let settings = sent_settings(&intent(&mut app, Intent::SendChat));
    assert_eq!(settings.worktree, None);
}

#[test]
fn the_worktree_picker_names_the_pull_requests_branch_until_the_chip_goes() {
    let Setup { mut app, .. } = setup();
    intent(&mut app, Intent::OpenOpenedLink { url: pr_link(15) });
    assert_eq!(view(&app).worktree.summary, "No worktree", "not read yet");
    forge_answers(
        &mut app,
        15,
        Ok(vec![forge_pull(15, "fix/launch-crash", false)]),
    );
    let picker = view(&app).worktree;
    assert_eq!(picker.summary, "New worktree of apex · fix/launch-crash");
    assert!(!picker.can_edit);
    intent(&mut app, Intent::RemoveLinkPullRequest);
    let picker = view(&app).worktree;
    assert_eq!(picker.summary, "No worktree");
    assert!(picker.can_edit);
}
