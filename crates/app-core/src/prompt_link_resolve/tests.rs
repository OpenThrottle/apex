use ot_client::domain::{ChatAccess, ModelOption, UnixMillis};

use super::*;
use crate::link_router::parse_prompt_link;

const APEX: &str = "01a29e9e-0000-7000-8000-000000000001";
const FORK: &str = "01a29e9e-0000-7000-8000-000000000002";
const GITLAB: &str = "01a29e9e-0000-7000-8000-000000000003";
const TOOLS_A: &str = "01a29e9e-0000-7000-8000-000000000004";
const TOOLS_B: &str = "01a29e9e-0000-7000-8000-000000000005";
const ARCHIVED: &str = "01a29e9e-0000-7000-8000-000000000006";

fn id(text: &str) -> RepositoryId {
    text.parse().expect("repository id")
}

fn repo(repo_id: &str, name: &str, remote: Option<&str>) -> Repository {
    Repository {
        id: id(repo_id),
        name: name.to_owned(),
        remote_url: remote.map(str::to_owned),
        default_branch: Some("main".to_owned()),
        created_at: UnixMillis(1),
        updated_at: UnixMillis(1),
        archived_at: None,
    }
}

fn repositories() -> Vec<Repository> {
    let mut archived = repo(ARCHIVED, "old", Some("https://github.com/OpenThrottle/old"));
    archived.archived_at = Some(UnixMillis(2));
    vec![
        repo(APEX, "apex", Some("https://github.com/OpenThrottle/apex")),
        // Named like apex's remote, to show the remote wins over a name.
        repo(
            FORK,
            "OpenThrottle/apex-fork",
            Some("https://github.com/me/apex"),
        ),
        repo(
            GITLAB,
            "project",
            Some("https://gitlab.com/group/sub/project"),
        ),
        repo(TOOLS_A, "tools", Some("https://github.com/a/tools-one")),
        repo(TOOLS_B, "Tools", None),
        archived,
    ]
}

fn model(model_id: &str, name: &str) -> ModelOption {
    ModelOption {
        id: model_id.to_owned(),
        name: name.to_owned(),
        is_default: false,
        context_window: None,
        removed: false,
    }
}

fn driver(driver_id: &str, name: &str, models: Vec<ModelOption>) -> DriverCapabilities {
    DriverCapabilities {
        id: driver_id.to_owned(),
        name: name.to_owned(),
        models,
        efforts: Vec::new(),
        default_effort: String::new(),
        access_modes: ChatAccess::ALL.to_vec(),
        max_targets: 1,
        target_required: false,
        fork: false,
        permission_prompts: false,
        steer: false,
        native_compact: false,
        allowed_commands: false,
        hide_skills: false,
        no_tools: false,
        mcp: false,
        images: false,
        native_subagents: false,
    }
}

fn drivers() -> Vec<DriverCapabilities> {
    let mut gone = model("old-model", "Old");
    gone.removed = true;
    vec![
        driver(
            "claude",
            "Claude Code",
            vec![
                model("opus", "Opus"),
                model("sonnet", "Sonnet"),
                // An added model with a Settings › Models custom name.
                model("claude-x-preview", "My preview"),
                gone,
            ],
        ),
        driver("codex", "Codex", vec![model("gpt-5-codex", "GPT-5 Codex")]),
    ]
}

fn resolve_url(url: &str) -> ResolvedDraft {
    let repositories = repositories();
    let drivers = drivers();
    let catalog = PromptLinkCatalog {
        repositories: &repositories,
        drivers: &drivers,
        default_driver: "claude",
    };
    let link = parse_prompt_link(url).expect("a prompt link");
    resolve(&link, &catalog).expect("a new thread's link")
}

#[test]
fn a_link_with_no_parameters_keeps_every_default() {
    let draft = resolve_url("openthrottle://new?prompt=hi");
    assert_eq!(
        draft,
        ResolvedDraft {
            prompt: "hi".to_owned(),
            stripped: 0,
            repo: RepoChoice::Default,
            driver: None,
            model: None,
            pull_request: None,
            ignored: Vec::new(),
        }
    );
    assert_eq!(draft.notice_lines(), vec![OPENED_FROM_LINK.to_owned()]);
}

#[test]
fn repo_matches_a_remote_owner_and_name_case_insensitively() {
    for value in [
        "OpenThrottle/apex",
        "openthrottle/APEX",
        "https://github.com/openthrottle/apex.git",
        "git@github.com:OpenThrottle/apex.git",
    ] {
        let draft = resolve_url(&format!("openthrottle://new?repo={value}"));
        assert_eq!(draft.repo, RepoChoice::One(id(APEX)), "{value}");
        assert!(draft.ignored.is_empty(), "{value}");
    }
    // A subgroup's project, by its whole path or its last two segments.
    for value in ["group/sub/project", "Sub/Project"] {
        let draft = resolve_url(&format!("openthrottle://new?repo={value}"));
        assert_eq!(draft.repo, RepoChoice::One(id(GITLAB)), "{value}");
    }
}

#[test]
fn repo_matches_a_name_case_insensitively_when_no_remote_does() {
    let draft = resolve_url("openthrottle://new?repo=APEX");
    assert_eq!(draft.repo, RepoChoice::One(id(APEX)));
    // A name that looks like an owner/name matches by name when no remote has that path.
    let draft = resolve_url("openthrottle://new?repo=openthrottle/apex-fork");
    assert_eq!(draft.repo, RepoChoice::One(id(FORK)));
}

#[test]
fn two_repositories_sharing_a_name_are_ambiguous() {
    let draft = resolve_url("openthrottle://new?repo=tools");
    assert_eq!(
        draft.repo,
        RepoChoice::Ambiguous(vec![id(TOOLS_A), id(TOOLS_B)])
    );
    assert!(draft.ignored.is_empty());
}

#[test]
fn an_unknown_or_archived_repo_is_ignored_and_the_default_kept() {
    for value in ["nope", "someone/apex-elsewhere", "old"] {
        let draft = resolve_url(&format!("openthrottle://new?repo={value}"));
        assert_eq!(draft.repo, RepoChoice::Default, "{value}");
        assert_eq!(
            draft.ignored,
            vec![IgnoredParam::UnknownRepo(value.to_owned())]
        );
        assert_eq!(
            draft.notice_lines()[1],
            format!("Ignored repo `{value}`: not known")
        );
    }
}

#[test]
fn provider_is_a_driver_id_case_insensitively() {
    let draft = resolve_url("openthrottle://new?provider=Codex");
    assert_eq!(draft.driver.as_deref(), Some("codex"));
    assert!(draft.ignored.is_empty());
}

#[test]
fn an_unknown_provider_is_ignored_and_the_default_kept() {
    let draft = resolve_url("openthrottle://new?provider=gemini&model=sonnet");
    assert_eq!(draft.driver, None);
    assert_eq!(
        draft.ignored,
        vec![IgnoredParam::UnknownProvider("gemini".to_owned())]
    );
    assert_eq!(
        draft.notice_lines()[1],
        "Ignored provider `gemini`: not known"
    );
    // The model is matched against the default driver instead.
    assert_eq!(draft.model.as_deref(), Some("sonnet"));
}

#[test]
fn model_is_an_id_or_a_custom_name_of_the_drafts_driver() {
    let draft = resolve_url("openthrottle://new?model=opus");
    assert_eq!(draft.model.as_deref(), Some("opus"));
    let draft = resolve_url("openthrottle://new?model=my+preview");
    assert_eq!(draft.model.as_deref(), Some("claude-x-preview"));
    let draft = resolve_url("openthrottle://new?provider=codex&model=GPT-5-CODEX");
    assert_eq!(draft.model.as_deref(), Some("gpt-5-codex"));
    assert!(draft.ignored.is_empty());
}

#[test]
fn an_unknown_or_removed_model_is_ignored_and_the_default_kept() {
    for value in ["nope", "old-model"] {
        let draft = resolve_url(&format!("openthrottle://new?model={value}"));
        assert_eq!(draft.model, None, "{value}");
        assert_eq!(
            draft.ignored,
            vec![IgnoredParam::UnknownModel(value.to_owned())]
        );
        assert_eq!(
            draft.notice_lines()[1],
            format!("Ignored model `{value}`: not known")
        );
    }
}

#[test]
fn a_model_of_another_driver_is_ignored_with_that_reason() {
    let draft = resolve_url("openthrottle://new?provider=codex&model=opus");
    assert_eq!(draft.driver.as_deref(), Some("codex"));
    assert_eq!(draft.model, None);
    assert_eq!(
        draft.ignored,
        vec![IgnoredParam::ModelOfOtherDriver {
            model: "opus".to_owned(),
            driver: "Claude Code".to_owned(),
        }]
    );
    assert_eq!(
        draft.notice_lines()[1],
        "Ignored model `opus`: it is a Claude Code model"
    );
    // With no provider, against the default driver.
    let draft = resolve_url("openthrottle://new?model=gpt-5-codex");
    assert_eq!(draft.model, None);
    assert!(matches!(
        draft.ignored.as_slice(),
        [IgnoredParam::ModelOfOtherDriver { driver, .. }] if driver == "Codex"
    ));
}

#[test]
fn pr_with_a_resolved_repo_is_a_pending_pull_request() {
    let draft = resolve_url("openthrottle://new?repo=OpenThrottle/apex&pr=123");
    assert_eq!(
        draft.pull_request,
        Some(PendingPullRequest {
            repository_id: id(APEX),
            number: 123,
        })
    );
    assert!(draft.ignored.is_empty());
}

#[test]
fn pr_without_a_resolvable_repo_needs_repo() {
    for url in [
        "openthrottle://new?pr=123",
        "openthrottle://new?repo=nope&pr=123",
        "openthrottle://new?repo=tools&pr=123",
    ] {
        let draft = resolve_url(url);
        assert_eq!(draft.pull_request, None, "{url}");
        assert_eq!(
            draft.ignored.last(),
            Some(&IgnoredParam::PrNeedsRepo("123".to_owned())),
            "{url}"
        );
        assert_eq!(
            draft.notice_lines().last().map(String::as_str),
            Some("Ignored pr `123`: needs repo"),
            "{url}"
        );
    }
}

#[test]
fn a_pr_that_is_not_a_number_is_ignored() {
    let draft = resolve_url("openthrottle://new?repo=apex&pr=abc");
    assert_eq!(draft.pull_request, None);
    assert_eq!(
        draft.ignored,
        vec![IgnoredParam::PrNotANumber("abc".to_owned())]
    );
}

#[test]
fn the_notice_is_opened_then_hidden_characters_then_ignored_parameters() {
    let draft = resolve_url(
        "openthrottle://new?prompt=a%E2%80%8Bb%E2%80%8Bc&repo=nope&provider=x&model=y&pr=1",
    );
    assert_eq!(draft.prompt, "abc");
    assert_eq!(
        draft.notice_lines(),
        vec![
            OPENED_FROM_LINK.to_owned(),
            "Removed 2 hidden characters".to_owned(),
            "Ignored repo `nope`: not known".to_owned(),
            "Ignored provider `x`: not known".to_owned(),
            "Ignored model `y`: not known".to_owned(),
            "Ignored pr `1`: needs repo".to_owned(),
        ]
    );
    let one = resolve_url("openthrottle://new?prompt=a%E2%80%8B");
    assert_eq!(one.notice_lines()[1], "Removed 1 hidden character");
}

#[test]
fn a_threads_prompt_link_resolves_to_nothing() {
    let repositories = repositories();
    let drivers = drivers();
    let catalog = PromptLinkCatalog {
        repositories: &repositories,
        drivers: &drivers,
        default_driver: "claude",
    };
    let link =
        parse_prompt_link("openthrottle://chat/01a2344c-9c46-7d8e-8b63-3a266532109f?prompt=x")
            .expect("a prompt link");
    assert_eq!(resolve(&link, &catalog), None);
}
