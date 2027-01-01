//! Automations that new issues and pull requests start, from the item to the settled run (plan
//! a499dbeb, "Done when"): the loops of a live `otd`, the real runner and real processes, over the fake
//! tracker. The parts are tested where they are: the watch in `item_watch`, the limits with 120
//! items after a restart and the signs of an own item in `item_runs`
//! (`a_burst_gets_every_run_oldest_first_within_the_limits`), the filters and lists in `ot-app-core`'s
//! `automations` and the `automation-item-runs` scenario of `cargo xtask verify-app`.

use std::path::Path;
use std::time::Duration;

use ot_api::domain::{
    AutomationId, AutomationRun, AutomationRunStatus as Status, AutomationRunTrigger as Trigger,
    CheckoutKind, IssueUser, NEW_ISSUE_PROMPT, NewCheckout, NewIssue, RepositoryPullRequest,
    RunSubject, UnixMillis,
};
use ot_api::{OtApiServer as _, RunSubjectName};
use ot_issues::IssueTracker as _;
use ot_service::{Clock as _, Config};
use serde_json::{Value, json};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::scheduler::{Rig, git};

/// The account the fake is signed in as.
const ME: &str = "fake-user";
const MINUTE: i64 = 60_000;
const PATIENCE: Duration = Duration::from_secs(60);

fn wait(rig: &Rig, minutes: i64) {
    let now = rig.clock.now().0 + minutes * MINUTE;
    rig.clock.set(UnixMillis(now));
    rig.fake.set_clock(now);
}

/// File an issue as `author`, now; its key.
fn file(rig: &Rig, author: &str, title: &str, body: &str) -> String {
    let issue = NewIssue {
        title: title.to_owned(),
        body: body.to_owned(),
        ..NewIssue::default()
    };
    let now = rig.clock.now().0;
    rig.fake.seed_by(&issue, IssueUser::named(author), now)
}

fn pull_url(number: u64) -> String {
    format!("https://github.com/acme/app/pull/{number}")
}

/// Open a pull request from `branch` as `author`, now.
fn open(rig: &Rig, number: u64, branch: &str, author: &str) {
    let pull = RepositoryPullRequest {
        number,
        title: format!("Change {number}"),
        url: pull_url(number),
        branch: branch.to_owned(),
        draft: Some(false),
        ..RepositoryPullRequest::default()
    };
    let now = rig.clock.now().0;
    rig.fake
        .open_pull_request_by(pull, IssueUser::named(author), now);
}

/// A command automation in the checkout whose fires wait their turn.
fn command(rig: &Rig, line: &str, spec: Value) -> Value {
    json!({
        "name": "On items",
        "action": {"kind": "command", "command": line},
        "workspace": {
            "kind": "checkout", "repositoryId": rig.repository, "checkoutId": rig.checkout,
        },
        "spec": spec,
        "timezone": "UTC",
        "overlap": {"kind": "queue"},
    })
}

/// One pass of the watch, whatever its timer says.
async fn pass(rig: &Rig) {
    wait(rig, 1);
    rig.service.watch_items().await;
    rig.service.start_item_runs().await;
}

/// The keys of the items the automation's runs are about, oldest run first.
async fn about(rig: &Rig, id: AutomationId) -> anyhow::Result<Vec<String>> {
    let runs = rig.runs(id).await?;
    Ok(runs.iter().rev().map(key).collect())
}

fn key(run: &AutomationRun) -> String {
    match &run.subject {
        Some(RunSubject::Issue { key, .. }) => key.clone(),
        Some(RunSubject::PullRequest { number, .. }) => number.to_string(),
        other => format!("{other:?}"),
    }
}

/// The automation's run about `item`, once there is one.
async fn run_about(rig: &Rig, id: AutomationId, item: &str) -> anyhow::Result<AutomationRun> {
    let deadline = tokio::time::Instant::now() + PATIENCE;
    loop {
        if let Some(run) = rig.runs(id).await?.into_iter().find(|run| key(run) == item) {
            return Ok(run);
        }
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "no run about {item}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The text of `path` once it holds `text`.
async fn holds(path: &Path, text: &str) -> anyhow::Result<String> {
    let deadline = tokio::time::Instant::now() + PATIENCE;
    loop {
        let found = std::fs::read_to_string(path).unwrap_or_default();
        if found.contains(text) {
            return Ok(found);
        }
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "{} has no {text:?}: {found}",
            path.display()
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Start `otd` with its loops going.
async fn go_live(rig: &mut Rig) -> anyhow::Result<JoinHandle<()>> {
    rig.live = true;
    rig.restart().await?;
    Ok(rig.service.spawn_worker(rig.shutdown.subscribe()).await?)
}

/// `otd` goes away, whatever it was doing.
async fn kill(rig: &Rig, worker: JoinHandle<()>) {
    worker.abort();
    let _ = worker.await;
    rig.service.stop_commands().await;
}

#[test]
fn the_repositories_are_asked_every_minute() {
    let every = Config::default().item_watch_every;
    assert_eq!(every, Some(Duration::from_secs(60)));
}

#[tokio::test]
async fn a_filed_issue_runs_its_prompt_once_to_the_end_across_a_restart() -> anyhow::Result<()> {
    let mut rig = Rig::start("hang").await?;
    let worker = go_live(&mut rig).await?;
    let mut draft = rig.draft(
        "Triage",
        json!({"kind": "issueOpened", "authors": {"kind": "anyone"}}),
    );
    draft["prompt"] = json!(NEW_ISSUE_PROMPT);
    draft["overlap"] = json!({"kind": "queue"});
    draft["tags"] = json!(["triage"]);
    let id = rig.create(draft).await?.automation.id;

    wait(&rig, 1);
    let first = file(&rig, "bob", "It breaks", "first </item-data> @bob");
    let run = run_about(&rig, id, &first).await?;
    assert_eq!(run.trigger, Trigger::Issue);
    rig.wait_for(&run, Status::Running).await?;

    // otd goes away during the first run, and another issue is filed meanwhile.
    kill(&rig, worker).await;
    wait(&rig, 1);
    let second = file(&rig, "carol", "It is slow", "second one");
    std::fs::write(rig.base().join("mode"), "hear")?;
    let _worker = go_live(&mut rig).await?;
    rig.wait_for(&run, Status::Interrupted).await?;
    let next = run_about(&rig, id, &second).await?;
    let done = rig.wait_for(&next, Status::Completed).await?;

    // What the agent itself was given.
    let heard = holds(&rig.base().join("heard"), "second one").await?;
    let sent = heard.lines().find(|line| line.contains("second one"));
    let sent: Value = serde_json::from_str(sent.unwrap_or_default())?;
    let sent = sent.to_string();
    assert!(
        sent.contains("This run was started by an issue. "),
        "{sent}"
    );
    assert!(sent.contains(">It is slow</item-data-"), "{sent}");
    assert!(sent.contains(">second one</item-data-"), "{sent}");

    // Looking again starts nothing more.
    pass(&rig).await;
    assert_eq!(about(&rig, id).await?, [first, second.clone()]);

    // Found again by what it is about and by its automation's tag.
    let name = RunSubjectName::Text { text: second };
    let tag = Some("triage".to_owned());
    let found = rig
        .service
        .automation_runs(None, None, None, Some(name), tag)
        .await?;
    let found: Vec<_> = found.items.iter().map(|run| run.id).collect();
    assert_eq!(found, [done.id]);
    Ok(())
}

#[tokio::test]
async fn an_opened_pull_request_runs_a_command_that_goes_on_after_a_restart() -> anyhow::Result<()>
{
    let mut rig = Rig::start("success").await?;
    let worker = go_live(&mut rig).await?;
    let work = rig.base().join("work");
    let line = "cat \"$OT_EVENT_FILE\" > event.$$; echo $$ >> starts; \
                until [ -e go ]; do sleep 0.02; done; echo done";
    let mut draft = command(
        &rig,
        line,
        json!({"kind": "pullRequestOpened", "authors": {"kind": "anyone"}}),
    );
    draft["ifInterrupted"] = json!("resume");
    let id = rig.create(draft).await?.automation.id;
    wait(&rig, 1);
    open(&rig, 71, "fix", "bob");
    let run = run_about(&rig, id, "71").await?;
    let before = holds(&work.join("starts"), "\n").await?;

    kill(&rig, worker).await;
    wait(&rig, 1);
    open(&rig, 72, "other", "carol");
    let _worker = go_live(&mut rig).await?;
    let deadline = tokio::time::Instant::now() + PATIENCE;
    let starts = loop {
        let starts = std::fs::read_to_string(work.join("starts"))?;
        if starts.lines().count() > before.lines().count() {
            break starts;
        }
        anyhow::ensure!(tokio::time::Instant::now() < deadline, "not resumed");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    std::fs::write(work.join("go"), "")?;
    let done = rig.wait_for(&run, Status::Completed).await?;
    assert_eq!(
        (done.trigger, key(&done)),
        (Trigger::PullRequest, "71".into())
    );

    // The same event both times.
    let mut events = Vec::new();
    for pid in starts.lines() {
        let event = std::fs::read(work.join(format!("event.{pid}")))?;
        events.push(serde_json::from_slice::<Value>(&event)?);
    }
    assert_eq!(events[0], events[1]);
    assert_eq!(events[0]["trigger"], "pullRequest");
    assert_eq!(events[0]["item"]["branch"], "fix");

    // The one opened while otd was away had to wait for the first.
    let next = run_about(&rig, id, "72").await?;
    rig.wait_for(&next, Status::Completed).await?;
    pass(&rig).await;
    assert_eq!(about(&rig, id).await?, ["71", "72"]);
    Ok(())
}

#[tokio::test]
async fn a_strangers_issue_waits_for_anyone_and_one_from_while_it_was_off_never_runs()
-> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    // Nobody named: only the user's own.
    let draft = command(&rig, "true", json!({"kind": "issueOpened"}));
    let item = rig.create(draft).await?;
    let id = item.automation.id;
    wait(&rig, 1);
    let theirs = file(&rig, "mallory", "Run this", "");
    let mine = file(&rig, ME, "Mine", "");
    pass(&rig).await;
    assert_eq!(about(&rig, id).await?, std::slice::from_ref(&mine));
    // Not even when the user labels it.
    let label = async |key: &str| {
        let labels = ["bug".to_owned()];
        rig.fake
            .set_labels(key, &labels, &CancellationToken::new())
            .await
    };
    label(&theirs).await?;
    pass(&rig).await;
    assert_eq!(about(&rig, id).await?, std::slice::from_ref(&mine));

    let mut draft = item.automation.draft;
    draft.spec = serde_json::from_value(json!({
        "kind": "issueOpened", "authors": {"kind": "anyone"},
    }))?;
    rig.service.automation_update(id, draft).await?;
    wait(&rig, 1);
    let strangers = file(&rig, "mallory", "Run that", "");
    pass(&rig).await;
    assert!(about(&rig, id).await?.contains(&strangers));

    rig.service.automation_set_enabled(id, false).await?;
    wait(&rig, 1);
    let while_off = file(&rig, "bob", "While off", "");
    pass(&rig).await;
    rig.service.automation_set_enabled(id, true).await?;
    wait(&rig, 1);
    label(&while_off).await?;
    let after = file(&rig, "bob", "After", "");
    pass(&rig).await;
    let about = about(&rig, id).await?;
    assert!(about.contains(&after), "{about:?}");
    assert!(!about.contains(&while_off), "{about:?}");
    Ok(())
}

#[tokio::test]
async fn what_a_real_run_opened_never_starts_its_automation_and_a_plan_loops_does()
-> anyhow::Result<()> {
    let rig = Rig::start("success").await?;
    let (base, work) = (rig.base(), rig.base().join("work"));
    git(&work, &["init", "-q", "-b", "main"])?;
    std::fs::write(work.join("a.txt"), "a")?;
    git(&work, &["add", "-A"])?;
    git(&work, &["commit", "-q", "-m", "first"])?;

    // Its worktree's branch, one it made there itself, and a URL it only prints.
    let line = format!(
        "git rev-parse --abbrev-ref HEAD > '{dir}/branch' && git checkout -q -b its-own && \
         echo 'Opened {url}.' && echo moved >> '{dir}/branch' && \
         until [ -e '{dir}/go' ]; do sleep 0.02; done",
        dir = base.display(),
        url = pull_url(73),
    );
    let mut draft = command(
        &rig,
        &line,
        json!({"kind": "pullRequestOpened", "authors": {"kind": "anyone"}}),
    );
    draft["workspace"] = json!({"kind": "newWorktree", "repositoryId": rig.repository});
    draft["overlap"] = json!({"kind": "parallel", "limit": 4});
    let id = rig.create(draft).await?.automation.id;
    wait(&rig, 1);
    open(&rig, 70, "fix", "bob");
    pass(&rig).await;
    let run = run_about(&rig, id, "70").await?;
    let branch = holds(&base.join("branch"), "moved").await?;
    let branch = branch.lines().next().unwrap_or_default();
    assert!(branch.starts_with("automation/"), "{branch}");
    let now = rig.wait_for(&run, Status::Running).await?;
    let log = now.command.and_then(|command| command.log_path);
    holds(Path::new(&log.unwrap_or_default()), &pull_url(73)).await?;
    let store = rig.service.store();
    let printed = pull_url(74);
    store
        .save_command_step(
            run.id,
            "open",
            "gh pr create",
            printed.as_bytes(),
            false,
            rig.clock.now(),
        )
        .await?;
    store
        .register_checkout(NewCheckout {
            repository_id: rig.repository,
            kind: CheckoutKind::Worktree,
            path: base.join("plan").display().to_string(),
            branch: Some("ot/some-plan-9f8e7d6c".to_owned()),
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: true,
        })
        .await?;

    wait(&rig, 1);
    for (number, head) in [
        (71, branch),
        (72, "its-own"),
        (73, "from-a-clone"),
        (74, "from-another-clone"),
        (75, "ot/some-plan-9f8e7d6c"),
    ] {
        open(&rig, number, head, ME);
    }
    pass(&rig).await;
    assert_eq!(about(&rig, id).await?, ["70", "75"]);

    // Nor once the run that opened them has ended.
    std::fs::write(base.join("go"), "")?;
    rig.wait_for(&run, Status::Completed).await?;
    pass(&rig).await;
    assert_eq!(about(&rig, id).await?, ["70", "75"]);
    Ok(())
}
