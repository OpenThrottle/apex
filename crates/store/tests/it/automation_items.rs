//! Automations that new issues and pull requests start, and a run's subject and tags, against a real
//! SQLite file (plan a499dbeb).

use ot_api::domain::{
    AutomationAction, AutomationDraft, AutomationId, AutomationRunId, AutomationRunStatus,
    AutomationRunTrigger, AutomationSpec, ChatAccess, CheckoutKind, IssueTrackerKind, ItemAuthors,
    NewAutomation, NewCheckout, NewRepository, RunSubject, UnixMillis,
};
use ot_store::{
    CommandEnd, ItemFire, ItemTrace, ResumedBy, RunsWhere, SeenItem, Store, StoreError,
    WaitingFire, WatchFailure,
};
use serde_json::json;

/// Tuesday 2026-12-01 12:00 UTC.
const NOW: UnixMillis = UnixMillis(1_796_126_400_000);

struct World {
    _dir: tempfile::TempDir,
    store: Store,
    pool: sqlx::SqlitePool,
    /// An hourly prompt on an existing checkout.
    draft: AutomationDraft,
}

async fn world() -> anyhow::Result<World> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("otd.db");
    let store = Store::open(&path).await?;
    let pool = sqlx::SqlitePool::connect(&format!("sqlite:{}", path.display())).await?;
    let repository = store
        .register_repository(NewRepository {
            id: None,
            name: "apex".to_owned(),
            remote_url: None,
            default_branch: Some("main".to_owned()),
        })
        .await?;
    let checkout = store
        .register_checkout(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: "/work/apex".to_owned(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    let draft = serde_json::from_value(json!({
        "name": "Triage", "prompt": "Look", "driver": "claude", "access": "autoAcceptEdits",
        "workspace": { "kind": "checkout", "repositoryId": repository.id, "checkoutId": checkout.id },
        "spec": { "kind": "interval", "every": 1, "unit": "hours" }, "timezone": "UTC",
        "tags": ["triage", "apex"],
    }))?;
    Ok(World {
        _dir: dir,
        store,
        pool,
        draft,
    })
}

impl World {
    /// Have the automation `id` match items `numbers`, each opened a millisecond after the last.
    async fn matched(&self, id: AutomationId, numbers: &[i64]) -> anyhow::Result<()> {
        let watches = self.store.item_watches().await?;
        let watch = watches
            .iter()
            .find(|watch| watch.automation.id == id)
            .expect("it watches");
        let items: Vec<SeenItem> = numbers
            .iter()
            .map(|number| SeenItem {
                key: number.to_string(),
                opened_at: UnixMillis(NOW.0 + number),
                matches: true,
            })
            .collect();
        let matched = self.store.record_item_check(watch, &items, NOW).await?;
        assert_eq!(matched, numbers.len() as u64);
        Ok(())
    }

    /// The states of the items of the automation `id`, oldest opened first.
    async fn states(&self, id: AutomationId) -> anyhow::Result<Vec<String>> {
        let items = self.store.automation_items(id).await?;
        Ok(items.into_iter().map(|item| item.state).collect())
    }
}

fn subject(w: &World, trigger: AutomationRunTrigger, number: u64) -> RunSubject {
    let repository_id = w.draft.workspace.repository_id();
    let title = "It breaks".to_owned();
    match trigger {
        AutomationRunTrigger::Issue => RunSubject::Issue {
            repository_id,
            tracker: IssueTrackerKind::GitHub,
            key: number.to_string(),
            title,
            url: format!("https://github.com/o/r/issues/{number}"),
        },
        _ => RunSubject::PullRequest {
            repository_id,
            number,
            title,
            url: format!("https://github.com/o/r/pull/{number}"),
        },
    }
}

fn specs() -> [(AutomationSpec, AutomationRunTrigger); 2] {
    let authors = ItemAuthors::MeAnd {
        names: vec!["octocat".to_owned()],
    };
    let labels = vec!["bug".to_owned()];
    [
        (
            AutomationSpec::IssueOpened {
                authors: authors.clone(),
                labels: labels.clone(),
            },
            AutomationRunTrigger::Issue,
        ),
        (
            AutomationSpec::PullRequestOpened {
                authors,
                labels,
                check_out: false,
                from_forks: false,
            },
            AutomationRunTrigger::PullRequest,
        ),
    ]
}

fn new(draft: AutomationDraft) -> NewAutomation {
    NewAutomation {
        id: None,
        draft,
        enabled: true,
        imported_cron: None,
        idempotency_key: Some("key".to_owned()),
    }
}

#[tokio::test]
async fn an_item_automation_reads_back_has_no_clock_and_fires_only_on_an_item() -> anyhow::Result<()>
{
    let w = world().await?;
    for (spec, _) in specs() {
        let mut draft = w.draft.clone();
        draft.spec = spec;
        let made = w.store.create_automation(new(draft.clone()), NOW).await?;
        assert_eq!(made.draft, draft);
        assert_eq!((made.enabled, made.next_fire_at), (true, None));
        draft.tags = vec!["other".to_owned()];
        let updated = w
            .store
            .update_automation(made.id, draft.clone(), NOW)
            .await?;
        assert_eq!(updated.draft, draft);
        let copy = w.store.duplicate_automation(made.id, NOW).await?;
        assert_eq!(copy.draft.tags, draft.tags);
        for trigger in [AutomationRunTrigger::Schedule, AutomationRunTrigger::RunNow] {
            let fired = w.store.fire_automation(made.id, trigger, NOW, NOW).await;
            assert!(matches!(fired, Err(StoreError::Invalid(_))), "{fired:?}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn an_item_run_on_a_checkout_is_capped_at_accepting_edits() -> anyhow::Result<()> {
    let w = world().await?;
    for (spec, trigger) in specs() {
        let mut draft = w.draft.clone();
        draft.spec = spec;
        // Full access is refused when it is saved, and Auto is lowered when it runs.
        draft.access = ChatAccess::FullAccess;
        assert!(
            w.store
                .create_automation(new(draft.clone()), NOW)
                .await
                .is_err()
        );
        draft.access = ChatAccess::Auto;
        draft.agent_access = ChatAccess::Auto;
        let subject = subject(&w, trigger, 42);
        let wait = |run_id, prompt| WaitingFire {
            run_id,
            trigger,
            scheduled_for: NOW,
            prompt,
            delivery: None,
            item: Some(ItemFire {
                subject: &subject,
                claims: Some("42"),
                pull: None,
            }),
            reason: "waits",
            as_agent: false,
        };
        let prompt = w.store.create_automation(new(draft.clone()), NOW).await?;
        w.matched(prompt.id, &[42]).await?;
        let run = AutomationRunId::new_v7();
        w.store
            .queue_automation_run(prompt.id, wait(run, Some("An issue")), NOW)
            .await?;
        let fired = w
            .store
            .start_waiting_run(run, NOW)
            .await?
            .expect("it still waits");
        assert_eq!(fired.run.trigger, trigger);
        assert_eq!(fired.turn.access, ChatAccess::AutoAcceptEdits);
        assert_eq!(fired.chat.access, ChatAccess::AutoAcceptEdits);

        draft.action = AutomationAction::Command {
            command: "make".to_owned(),
        };
        let command = w.store.create_automation(new(draft), NOW).await?;
        w.matched(command.id, &[42]).await?;
        let run = AutomationRunId::new_v7();
        w.store
            .queue_automation_run(command.id, wait(run, None), NOW)
            .await?;
        let ceiling = w.store.command_run_ceiling(run).await?.expect("a ceiling");
        assert_eq!(ceiling.access, ChatAccess::AutoAcceptEdits);
    }
    Ok(())
}

#[tokio::test]
async fn an_agent_cannot_make_change_or_delete_an_item_automation() -> anyhow::Result<()> {
    let w = world().await?;
    let own = w
        .store
        .create_automation_as_agent(new(w.draft.clone()), NOW)
        .await?;
    for (spec, _) in specs() {
        let refused = |result: Result<_, StoreError>| match result {
            Err(StoreError::Invalid(why)) => assert!(why.contains("an agent may not"), "{why}"),
            other => panic!("not refused: {other:?}"),
        };
        let mut draft = w.draft.clone();
        draft.spec = spec;
        let mut asked = new(draft.clone());
        asked.idempotency_key = Some("another".to_owned());
        refused(w.store.create_automation_as_agent(asked, NOW).await);
        refused(
            w.store
                .update_automation_as_agent(own.id, draft.clone(), NOW)
                .await,
        );
        // The user gave the agent's own automation such a trigger: it is not the agent's any more.
        w.store.update_automation(own.id, draft, NOW).await?;
        refused(
            w.store
                .update_automation_as_agent(own.id, w.draft.clone(), NOW)
                .await,
        );
        refused(w.store.delete_automation_as_agent(own.id, NOW).await);
        w.store
            .update_automation(own.id, w.draft.clone(), NOW)
            .await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_runs_subject_and_tags_read_back() -> anyhow::Result<()> {
    let w = world().await?;
    let made = w.store.create_automation(new(w.draft.clone()), NOW).await?;
    let run = w
        .store
        .fire_automation(made.id, AutomationRunTrigger::RunNow, NOW, NOW)
        .await?
        .run;
    assert!(run.subject.is_none());
    assert_eq!(run.tags, ["triage", "apex"], "its automation's");
    let subject = RunSubject::Issue {
        repository_id: w.draft.workspace.repository_id(),
        tracker: IssueTrackerKind::Linear,
        key: "ENG-42".to_owned(),
        title: "Crash".to_owned(),
        url: "https://linear.app/a/issue/ENG-42".to_owned(),
    };
    sqlx::query("UPDATE automation_runs SET subject = ?2, subject_ref = ?3 WHERE id = ?1")
        .bind(run.id.to_string())
        .bind(serde_json::to_string(&subject)?)
        .bind(subject.reference())
        .execute(&w.pool)
        .await?;
    for tag in ["urgent", "crash"] {
        sqlx::query("INSERT INTO automation_run_tags (run_id, tag) VALUES (?1, ?2)")
            .bind(run.id.to_string())
            .bind(tag)
            .execute(&w.pool)
            .await?;
    }
    let run = w.store.get_automation_run(run.id).await?.expect("the run");
    assert_eq!(run.subject, Some(subject));
    assert_eq!(
        run.tags,
        ["triage", "apex", "urgent", "crash"],
        "in the order they were added"
    );
    Ok(())
}

impl World {
    async fn command(&self, spec: serde_json::Value) -> anyhow::Result<AutomationId> {
        let mut draft = serde_json::to_value(&self.draft)?;
        draft["action"] = json!({"kind": "command", "command": "./x.sh"});
        draft["spec"] = spec;
        for prompts in ["prompt", "driver"] {
            draft[prompts] = json!("");
        }
        let mut new = new(serde_json::from_value(draft)?);
        new.idempotency_key = None;
        Ok(self.store.create_automation(new, NOW).await?.id)
    }

    async fn run(&self, id: AutomationId) -> anyhow::Result<AutomationRunId> {
        let run = AutomationRunId::new_v7();
        self.store
            .fire_command(id, run, AutomationRunTrigger::RunNow, NOW, NOW)
            .await?;
        Ok(run)
    }

    async fn fail(&self, run: AutomationRunId) -> anyhow::Result<()> {
        let end = CommandEnd {
            status: AutomationRunStatus::Failed,
            exit_code: Some(1),
            outcome: None,
        };
        self.store.settle_command_run(run, &end, NOW).await?;
        Ok(())
    }
}

fn hourly() -> serde_json::Value {
    json!({"kind": "interval", "every": 1, "unit": "hours"})
}

fn tags(list: &[&str]) -> Vec<String> {
    list.iter().map(|&tag| tag.to_owned()).collect()
}

#[tokio::test]
async fn a_scripts_subject_and_tags_survive_resume_and_start_over() -> anyhow::Result<()> {
    let w = world().await?;
    let id = w.command(hourly()).await?;
    let run = w.run(id).await?;
    let about = subject(&w, AutomationRunTrigger::Issue, 7);
    w.store.set_command_subject(run, &about, NOW).await?;
    w.store
        .tag_command_run(run, &tags(&["b", "a", "b"]), false, NOW)
        .await?;
    let tagged = w
        .store
        .tag_command_run(run, &tags(&["apex", "never had"]), true, NOW)
        .await?;
    assert_eq!(tagged.tags, ["triage", "b", "a"]);

    // Ten at most, the fixed ones included, and all or none.
    let eight: Vec<String> = (0..8).map(|n| format!("n{n}")).collect();
    let refused = w.store.tag_command_run(run, &eight, false, NOW).await;
    let why = refused.expect_err("an eleventh").to_string();
    assert!(why.contains("at most 10 tags, not 11"), "{why}");
    let full = w
        .store
        .tag_command_run(run, &eight[..7], false, NOW)
        .await?;
    assert_eq!(full.tags.len(), 10);

    w.fail(run).await?;
    let ended = w.store.tag_command_run(run, &eight, true, NOW).await;
    assert!(ended.is_err(), "it has ended");

    // Its automation's tags have changed since.
    let mut draft = w.store.get_automation(id).await?.expect("it").draft;
    draft.tags = tags(&["new"]);
    w.store.update_automation(id, draft, NOW).await?;
    let old = w.store.get_automation_run(run).await?.expect("it");
    let again = w
        .store
        .start_command_over(&old, AutomationRunId::new_v7(), NOW)
        .await?;
    let resumed = w
        .store
        .resume_command_run(run, ResumedBy::Person, NOW)
        .await?
        .expect("resumed");
    for run in [&old, &again, &resumed] {
        assert_eq!(run.subject.as_ref(), Some(&about));
        assert_eq!(run.tags, full.tags);
    }
    let fresh = w.run(id).await?;
    let fresh = w.store.get_automation_run(fresh).await?.expect("it");
    assert_eq!(fresh.tags, ["new"]);
    Ok(())
}

#[tokio::test]
async fn runs_are_found_by_subject_and_tag_across_automations() -> anyhow::Result<()> {
    let w = world().await?;
    let automations = [w.command(hourly()).await?, w.command(hourly()).await?];
    let about = subject(&w, AutomationRunTrigger::Issue, 7);
    let (mut both, mut subject_only) = (Vec::new(), Vec::new());
    // All made at one moment, so that only their ids order them.
    for n in 0..12 {
        let run = w.run(automations[n % 2]).await?;
        if n % 3 != 0 {
            w.store.set_command_subject(run, &about, NOW).await?;
            subject_only.push(run);
            if n % 3 == 1 {
                w.store
                    .tag_command_run(run, &tags(&["hot"]), false, NOW)
                    .await?;
                both.push(run);
            }
        }
    }
    let references = [about.reference(), "url:https://other.example/".to_owned()];
    let found = async |which: RunsWhere<'_>| -> anyhow::Result<Vec<AutomationRunId>> {
        let (mut ids, mut after) = (Vec::new(), None);
        loop {
            let page = w.store.page_runs(&which, after, 3).await?;
            ids.extend(page.items.iter().map(|run| run.id));
            after = page.next;
            if after.is_none() {
                return Ok(ids);
            }
            // One made between two pages moves nothing.
            w.run(automations[0]).await?;
        }
    };
    let by_subject = RunsWhere {
        subjects: Some(&references),
        ..RunsWhere::default()
    };
    for list in [&mut both, &mut subject_only] {
        list.sort_by_key(|id| std::cmp::Reverse(id.to_string()));
    }
    assert_eq!(found(by_subject).await?, subject_only);
    let by_tag = RunsWhere {
        tag: Some("hot"),
        ..RunsWhere::default()
    };
    assert_eq!(found(by_tag).await?, both);
    let by_both = RunsWhere {
        tag: Some("hot"),
        ..by_subject
    };
    assert_eq!(found(by_both).await?, both);
    let of_one = RunsWhere {
        automation: Some(automations[1]),
        ..by_both
    };
    let page = w.store.page_runs(&of_one, None, 50).await?.items;
    assert!(!page.is_empty() && page.len() < both.len());
    assert!(page.iter().all(|run| run.automation_id == automations[1]));
    let no_such = RunsWhere {
        subjects: Some(&[]),
        ..RunsWhere::default()
    };
    assert_eq!(found(no_such).await?, []);
    assert_eq!(
        w.store.automation_run_tags().await?,
        ["apex", "hot", "triage"]
    );
    Ok(())
}

#[tokio::test]
async fn naming_the_issue_a_script_filed_does_not_hide_whose_it_is() -> anyhow::Result<()> {
    let w = world().await?;
    let id = w
        .command(json!({"kind": "issueOpened", "authors": {"kind": "anyone"}}))
        .await?;
    w.matched(id, &[1]).await?;
    let began = subject(&w, AutomationRunTrigger::Issue, 1);
    let filed = subject(&w, AutomationRunTrigger::Issue, 2);
    let run = AutomationRunId::new_v7();
    let item = ItemFire {
        subject: &began,
        claims: Some("1"),
        pull: None,
    };
    w.store
        .fire_item_command(id, run, AutomationRunTrigger::Issue, item, NOW)
        .await?;
    w.store.start_command_run(run, "/log", NOW).await?;
    w.store.set_command_subject(run, &filed, NOW).await?;
    let repository_id = w.draft.workspace.repository_id();
    for (about, key, its) in [(&began, "1", false), (&filed, "2", true)] {
        let reference = about.reference();
        let trace = ItemTrace {
            reference: &reference,
            repository_id,
            key,
            url: "",
            opened_at: NOW,
            first_seen_at: NOW,
        };
        let may = w.store.automation_may_have_opened(id, &trace).await?;
        assert_eq!(may, its, "{key}");
    }
    Ok(())
}

#[tokio::test]
async fn an_item_starts_one_run_about_it() -> anyhow::Result<()> {
    let w = world().await?;
    for (spec, trigger) in specs() {
        let mut draft = w.draft.clone();
        draft.spec = spec;
        let id = w.store.create_automation(new(draft), NOW).await?.id;
        w.matched(id, &[1, 2, 3]).await?;
        let (one, two, three) = (
            subject(&w, trigger, 1),
            subject(&w, trigger, 2),
            subject(&w, trigger, 3),
        );
        let claim = |subject, claims| ItemFire {
            subject,
            claims,
            pull: None,
        };
        let fire = async |trigger, item| {
            w.store
                .fire_item_automation(id, trigger, "Look", item, NOW)
                .await
        };
        let fired = fire(trigger, claim(&one, Some("1"))).await?;
        assert_eq!(fired.run.trigger, trigger);
        assert_eq!(fired.run.subject.as_ref(), Some(&one));
        let again = fire(trigger, claim(&one, Some("1"))).await;
        assert!(matches!(again, Err(StoreError::NotFound(_))), "{again:?}");
        let runs = w.store.item_runs_since(id, UnixMillis(0)).await?;
        assert_eq!(runs, 1, "the refused fire left no run");

        // Only a linked issue: a thread has its pull requests from elsewhere.
        let links = w.store.chat_issue_links(fired.chat.id).await?;
        assert_eq!(
            links.len(),
            usize::from(trigger == AutomationRunTrigger::Issue)
        );

        // Run now leaves the item its automatic run, and needs the trigger to say so.
        let wrong = fire(trigger, claim(&two, None)).await;
        assert!(matches!(wrong, Err(StoreError::Invalid(_))), "{wrong:?}");
        let by_hand = fire(AutomationRunTrigger::RunNow, claim(&two, None)).await?;
        assert_eq!(by_hand.run.subject.as_ref(), Some(&two));
        assert_eq!(w.states(id).await?, ["started", "waiting", "waiting"]);

        let skipped = w.store.skip_item(id, "2", &two, "one is open", NOW).await?;
        assert_eq!(skipped.status, AutomationRunStatus::Skipped);
        assert_eq!(skipped.subject.as_ref(), Some(&two));
        w.store.ignore_item(id, "3", NOW).await?;
        assert!(w.store.ignore_item(id, "3", NOW).await.is_err());
        assert!(fire(trigger, claim(&three, Some("3"))).await.is_err());
        assert_eq!(w.states(id).await?, ["started", "skipped", "ignored"]);
        assert_eq!(w.store.item_runs_since(id, UnixMillis(0)).await?, 1);
    }
    Ok(())
}

#[tokio::test]
async fn a_watch_says_when_it_was_checked_when_that_worked_and_what_waits() -> anyhow::Result<()> {
    let w = world().await?;
    let [(spec, _), _] = specs();
    let mut draft = w.draft.clone();
    draft.spec = spec;
    let id = w.store.create_automation(new(draft.clone()), NOW).await?.id;
    let progress = async || {
        let progress = w.store.item_watch_progress(id).await?;
        progress.ok_or_else(|| anyhow::anyhow!("no such automation"))
    };
    assert_eq!(progress().await?.checked_at, None, "not asked yet");

    let mut changes = w.store.subscribe_changes();
    w.matched(id, &[1, 2]).await?;
    assert!(changes.try_recv().is_ok(), "what waits is on the screen");
    let worked = progress().await?;
    assert_eq!((worked.waiting, worked.error.as_deref()), (2, None));
    assert!(worked.succeeded_at.is_some() && worked.succeeded_at == worked.checked_at);

    let fail = async |at: i64, offline: bool| {
        let watch = w.store.item_watches().await?.remove(0);
        let failure = WatchFailure {
            reason: "not signed in",
            offline,
            notified: false,
        };
        w.store
            .record_item_check_failure(&watch, failure, UnixMillis(NOW.0 + at))
            .await?;
        progress().await
    };
    let failed = fail(60_000, false).await?;
    assert_eq!(failed.checked_at, Some(UnixMillis(NOW.0 + 60_000)));
    assert_eq!(failed.succeeded_at, worked.succeeded_at);
    assert_eq!(failed.error.as_deref(), Some("not signed in"));
    assert!(!failed.offline);
    assert!(fail(120_000, true).await?.offline);

    // An edit asks again from where the waiting items begin, which is not when it last worked.
    draft.spec = AutomationSpec::IssueOpened {
        authors: ItemAuthors::Anyone,
        labels: vec!["other".to_owned()],
    };
    let later = UnixMillis(NOW.0 + 180_000);
    w.store.update_automation(id, draft, later).await?;
    assert_eq!(progress().await?.succeeded_at, worked.succeeded_at);
    w.store.set_automation_enabled(id, false, later).await?;
    w.store.set_automation_enabled(id, true, later).await?;
    let again = progress().await?;
    assert_eq!((again.checked_at, again.succeeded_at), (None, None));
    Ok(())
}

#[tokio::test]
async fn turning_it_off_drops_what_waits_and_an_edit_judges_it_again() -> anyhow::Result<()> {
    let w = world().await?;
    let [(spec, _), _] = specs();
    let mut draft = w.draft.clone();
    draft.spec = spec;
    let id = w.store.create_automation(new(draft.clone()), NOW).await?.id;
    w.matched(id, &[1, 2]).await?;
    w.store.ignore_item(id, "1", NOW).await?;
    let later = UnixMillis(NOW.0 + 60_000);
    draft.spec = AutomationSpec::IssueOpened {
        authors: ItemAuthors::Me,
        labels: Vec::new(),
    };
    w.store.update_automation(id, draft.clone(), later).await?;
    assert_eq!(w.states(id).await?, ["ignored", "unmatched"]);
    let watch = w.store.item_watches().await?.remove(0);
    assert!(
        watch.cursor <= UnixMillis(NOW.0 + 2),
        "it is asked for again"
    );

    w.matched(id, &[2]).await?;
    draft.name = "Renamed".to_owned();
    w.store.update_automation(id, draft, later).await?;
    assert_eq!(w.states(id).await?, ["ignored", "waiting"]);
    w.store.set_automation_enabled(id, false, later).await?;
    assert_eq!(w.states(id).await?, ["ignored", "ignored"]);
    Ok(())
}
