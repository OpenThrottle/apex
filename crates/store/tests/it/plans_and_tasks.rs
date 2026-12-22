//! Plans and tasks against a real SQLite file.

use ot_api::domain::{
    Decision, NewPlan, NewPlanTag, NewTask, Patch, PlanDraft, PlanId, PlanPatch, PlanSort,
    Reported, TaskCaveats, TaskDraft, TaskPatch, WorkStatus,
};
use ot_store::{PlanKey, PlanPageQuery, Store, StoreError};

async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("nested/otd.db")).await?;
    Ok((dir, store))
}

fn new_plan(title: &str) -> NewPlan {
    NewPlan {
        title: title.to_owned(),
        author: "visormatt".to_owned(),
        category: "spike".to_owned(),
        ..NewPlan::default()
    }
}

fn new_task(plan_id: PlanId, title: &str) -> NewTask {
    NewTask::new(plan_id, title)
}

#[tokio::test]
async fn plans_round_trip_and_list_newest_first() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let first = store.create_plan(new_plan("first")).await?;
    let second = store.create_plan(new_plan("second")).await?;

    assert_eq!(first.status, WorkStatus::Pending);
    assert_eq!(store.get_plan(first.id).await?, Some(first.clone()));
    let ids: Vec<_> = store
        .list_plans()
        .await?
        .into_iter()
        .map(|p| p.id)
        .collect();
    assert_eq!(ids, vec![second.id, first.id]);
    Ok(())
}

#[tokio::test]
async fn a_v1_id_is_kept() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let v1: PlanId = "9be2c046-27d7-4ba8-bf99-cb7f1dcb16d8".parse()?;
    let plan = store
        .create_plan(NewPlan {
            id: Some(v1),
            ..new_plan("imported")
        })
        .await?;
    assert_eq!(plan.id, v1);
    Ok(())
}

#[tokio::test]
async fn completing_stamps_completed_at_and_reopening_clears_it() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan = store.create_plan(new_plan("p")).await?;
    let done = store
        .update_plan(
            plan.id,
            PlanPatch {
                status: Some(WorkStatus::Completed),
                ..PlanPatch::default()
            },
        )
        .await?;
    assert!(done.completed_at.is_some());
    assert_eq!(done.title, "p", "fields not in the patch are kept");

    let reopened = store
        .update_plan(
            plan.id,
            PlanPatch {
                status: Some(WorkStatus::InProgress),
                ..PlanPatch::default()
            },
        )
        .await?;
    assert_eq!(reopened.completed_at, None);
    Ok(())
}

#[tokio::test]
async fn tasks_append_in_gaps_and_list_in_run_order() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan = store.create_plan(new_plan("p")).await?;
    let a = store.create_task(new_task(plan.id, "a")).await?;
    let b = store.create_task(new_task(plan.id, "b")).await?;
    let between = store
        .create_task(NewTask {
            sort_order: Some(1500),
            ..new_task(plan.id, "between")
        })
        .await?;

    assert_eq!((a.sort_order, b.sort_order), (1000, 2000));
    let titles: Vec<_> = store
        .list_tasks(plan.id)
        .await?
        .into_iter()
        .map(|t| t.title)
        .collect();
    assert_eq!(titles, ["a", "between", "b"]);
    assert_eq!(
        store.get_task(between.id).await?.map(|t| t.sort_order),
        Some(1500)
    );
    Ok(())
}

#[tokio::test]
async fn a_task_for_a_missing_plan_is_not_found() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let err = store
        .create_task(new_task(PlanId::new_v7(), "orphan"))
        .await;
    assert!(matches!(err, Err(StoreError::NotFound("plan"))), "{err:?}");
    Ok(())
}

#[tokio::test]
async fn a_task_patch_sets_keeps_and_clears_caveats() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan = store.create_plan(new_plan("p")).await?;
    let task = store.create_task(new_task(plan.id, "t")).await?;
    let caveats = TaskCaveats {
        not_verified: Reported::Items(vec!["a live run".to_owned()]),
        decided: Reported::Items(vec![Decision {
            text: "kept the name".to_owned(),
            trust: false,
        }]),
        obstacles: Reported::Nothing,
    };

    let set = store
        .update_task(
            task.id,
            TaskPatch {
                caveats: Patch::Set(caveats.clone()),
                ..TaskPatch::default()
            },
        )
        .await?;
    assert_eq!(set.caveats.as_ref(), Some(&caveats));

    let kept = store
        .update_task(task.id, TaskPatch::status(WorkStatus::Completed))
        .await?;
    assert_eq!(kept.caveats.as_ref(), Some(&caveats));

    store
        .update_task(
            task.id,
            TaskPatch {
                caveats: Patch::Clear,
                ..TaskPatch::default()
            },
        )
        .await?;
    let cleared = store.get_task(task.id).await?.expect("the task is there");
    assert_eq!(cleared.caveats, None);
    Ok(())
}

#[tokio::test]
async fn status_changes_reach_subscribers() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan = store.create_plan(new_plan("p")).await?;
    let task = store.create_task(new_task(plan.id, "t")).await?;
    let mut events = store.subscribe();

    store
        .update_task(
            task.id,
            TaskPatch {
                summary: Patch::Set("no status, no event".to_owned()),
                ..TaskPatch::default()
            },
        )
        .await?;
    store
        .update_task(task.id, TaskPatch::status(WorkStatus::InProgress))
        .await?;

    let event = events.try_recv()?;
    assert_eq!(
        (event.task_id, event.status),
        (task.id, WorkStatus::InProgress)
    );
    assert!(
        events.try_recv().is_err(),
        "only the status change is published"
    );
    Ok(())
}

#[tokio::test]
async fn events_replay_in_order_and_old_ones_are_pruned() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan = store.create_plan(new_plan("p")).await?;
    let task = store.create_task(new_task(plan.id, "t")).await?;
    for status in [WorkStatus::InProgress, WorkStatus::Completed] {
        store
            .update_task(task.id, TaskPatch::status(status))
            .await?;
    }

    let all = store.events_after(0, Some(plan.id), 10).await?;
    let statuses: Vec<_> = all.iter().map(|e| e.status).collect();
    assert_eq!(statuses, [WorkStatus::InProgress, WorkStatus::Completed]);
    assert_eq!(store.latest_event_id().await?, all[1].event_id);
    let tail = store.events_after(all[0].event_id, None, 10).await?;
    assert_eq!(tail, all[1..]);
    assert!(
        store
            .events_after(0, Some(PlanId::new_v7()), 10)
            .await?
            .is_empty()
    );

    assert_eq!(store.prune_events(30).await?, 0, "fresh events stay");
    assert_eq!(
        store.events_pruned_through().await?,
        0,
        "nothing pruned yet"
    );
    let cutoff = ot_api::domain::UnixMillis::now().plus_millis(1_000);
    assert_eq!(store.prune_events_before(cutoff).await?, 2);
    assert!(store.events_after(0, None, 10).await?.is_empty());
    assert_eq!(store.events_pruned_through().await?, all[1].event_id);
    assert_eq!(store.prune_events_before(cutoff).await?, 0);
    assert_eq!(
        store.events_pruned_through().await?,
        all[1].event_id,
        "pruning nothing keeps the mark"
    );
    Ok(())
}

fn plan_draft(title: &str) -> PlanDraft {
    PlanDraft {
        plan: new_plan(title),
        status: None,
        summary: None,
    }
}

fn task_draft(plan_id: PlanId, title: &str) -> TaskDraft {
    TaskDraft {
        task: new_task(plan_id, title),
        status: None,
        summary: None,
    }
}

#[tokio::test]
async fn create_plans_keeps_order_status_and_summary() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plans = store
        .create_plans(vec![
            plan_draft("a"),
            PlanDraft {
                status: Some(WorkStatus::Completed),
                summary: Some("done".to_owned()),
                ..plan_draft("b")
            },
        ])
        .await?;
    assert_eq!(plans.len(), 2);
    assert_eq!(plans[0].title, "a");
    assert_eq!(plans[0].status, WorkStatus::Pending);
    assert_eq!(plans[1].status, WorkStatus::Completed);
    assert_eq!(plans[1].summary.as_deref(), Some("done"));
    assert!(plans[1].completed_at.is_some());
    assert_eq!(store.get_plan(plans[1].id).await?, Some(plans[1].clone()));
    Ok(())
}

#[tokio::test]
async fn a_failing_plan_in_a_batch_leaves_no_rows() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let id = PlanId::new_v7();
    let clashing = |title: &str| PlanDraft {
        plan: NewPlan {
            id: Some(id),
            ..new_plan(title)
        },
        ..plan_draft(title)
    };
    let failed = store
        .create_plans(vec![plan_draft("first"), clashing("dup"), clashing("dup2")])
        .await;
    assert!(failed.is_err(), "{failed:?}");
    assert!(store.list_plans().await?.is_empty());
    assert_eq!(store.search_dirty_count().await?, 0);
    Ok(())
}

#[tokio::test]
async fn create_tasks_appends_in_array_order_with_gaps() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan = store.create_plan(new_plan("p")).await?;
    let before = store.create_task(new_task(plan.id, "before")).await?;
    let mut events = store.subscribe();
    let tasks = store
        .create_tasks(vec![
            task_draft(plan.id, "a"),
            TaskDraft {
                task: NewTask {
                    sort_order: Some(10_000),
                    ..new_task(plan.id, "explicit")
                },
                ..task_draft(plan.id, "explicit")
            },
            TaskDraft {
                status: Some(WorkStatus::Completed),
                summary: Some("s".to_owned()),
                ..task_draft(plan.id, "c")
            },
        ])
        .await?;
    let orders: Vec<_> = tasks.iter().map(|t| t.sort_order).collect();
    assert_eq!(before.sort_order, 1000);
    assert_eq!(orders, vec![2000, 10_000, 11_000]);
    assert_eq!(tasks[2].status, WorkStatus::Completed);
    assert_eq!(tasks[2].summary.as_deref(), Some("s"));
    assert!(tasks[2].completed_at.is_some());
    // Only the non-PENDING one wrote a status event, and it was published.
    let event = events.try_recv()?;
    assert_eq!(event.task_id, tasks[2].id);
    assert!(events.try_recv().is_err());
    Ok(())
}

#[tokio::test]
async fn a_failing_task_in_a_batch_leaves_no_rows() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan = store.create_plan(new_plan("p")).await?;
    let mut events = store.subscribe();
    let failed = store
        .create_tasks(vec![
            TaskDraft {
                status: Some(WorkStatus::Completed),
                ..task_draft(plan.id, "one")
            },
            task_draft(plan.id, "two"),
            TaskDraft {
                task: NewTask {
                    parent_task_id: Some(ot_api::domain::TaskId::new_v7()),
                    ..new_task(plan.id, "bad parent")
                },
                ..task_draft(plan.id, "x")
            },
        ])
        .await;
    assert!(matches!(failed, Err(StoreError::NotFound(_))), "{failed:?}");
    assert!(store.list_tasks(plan.id).await?.is_empty());
    assert!(events.try_recv().is_err());

    let missing_plan = store
        .create_tasks(vec![
            task_draft(plan.id, "ok"),
            task_draft(PlanId::new_v7(), "orphan"),
        ])
        .await;
    assert!(matches!(missing_plan, Err(StoreError::NotFound("plan"))));
    assert!(store.list_tasks(plan.id).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn tags_are_stored_with_the_plan_in_one_transaction() -> anyhow::Result<()> {
    use ot_api::domain::{TagDimension, TagSource};
    let (_dir, store) = store().await?;
    let tagged = |title: &str, tags: &[&str]| PlanDraft {
        plan: NewPlan {
            tags: tags.iter().copied().map(NewPlanTag::new).collect(),
            ..new_plan(title)
        },
        ..plan_draft(title)
    };

    let single = store
        .create_plan(NewPlan {
            tags: vec![
                NewPlanTag::new("follow-up"),
                NewPlanTag {
                    tag: "review".to_owned(),
                    dimension: TagDimension::Phase,
                    source: TagSource::Human,
                },
                NewPlanTag::new("follow-up"),
            ],
            ..new_plan("one")
        })
        .await?;
    let tags = store.plan_tags(single.id).await?;
    assert_eq!(tags.len(), 2, "a repeated tag is kept once");
    assert_eq!(tags[0].tag, "follow-up");
    assert_eq!(tags[0].dimension, TagDimension::Domain);
    assert_eq!(tags[0].source, TagSource::Agent);
    assert_eq!(tags[1].dimension, TagDimension::Phase);
    assert_eq!(tags[1].source, TagSource::Human);

    let plans = store
        .create_plans(vec![tagged("a", &["x"]), tagged("b", &[])])
        .await?;
    assert_eq!(store.plan_tags(plans[0].id).await?.len(), 1);
    assert!(store.plan_tags(plans[1].id).await?.is_empty());

    // An invalid tag refuses the create, and in a batch leaves nothing behind.
    let bad = store
        .create_plan(NewPlan {
            tags: vec![NewPlanTag::new("Bad Tag")],
            ..new_plan("bad")
        })
        .await;
    assert!(matches!(bad, Err(StoreError::Invalid(_))), "{bad:?}");
    let before = store.list_plans().await?.len();
    let failed = store
        .create_plans(vec![tagged("c", &["ok"]), tagged("d", &["a--b"])])
        .await;
    assert!(matches!(failed, Err(StoreError::Invalid(_))), "{failed:?}");
    assert_eq!(store.list_plans().await?.len(), before);

    // Tags go with the plan.
    store.delete_plan(single.id).await?;
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM plan_tags WHERE plan_id = ?1")
        .bind(single.id.to_string())
        .fetch_one(store.pool())
        .await?;
    assert_eq!(left, 0);
    Ok(())
}

#[tokio::test]
async fn the_database_refuses_a_malformed_tag() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan = store.create_plan(new_plan("p")).await?;
    for tag in ["", "Up", "a b", "-a", "a-", "a--b", "a_b"] {
        let refused = sqlx::query(
            "INSERT INTO plan_tags (plan_id, tag, dimension, source, created_at)
             VALUES (?1, ?2, 'domain', 'agent', 1)",
        )
        .bind(plan.id.to_string())
        .bind(tag)
        .execute(store.pool())
        .await;
        assert!(refused.is_err(), "{tag:?} was stored");
    }
    Ok(())
}

/// Drafts for `n` plans, created in one transaction so they all tie on `created_at`.
fn drafts(n: usize, status: WorkStatus) -> Vec<PlanDraft> {
    (0..n)
        .map(|i| PlanDraft {
            plan: new_plan(&format!("p{i}")),
            status: Some(status),
            summary: None,
        })
        .collect()
}

/// Every page from the start, `limit` at a time, as plan ids.
async fn walk(
    store: &Store,
    limit: u32,
    statuses: Option<&[WorkStatus]>,
) -> anyhow::Result<Vec<PlanId>> {
    let mut ids = Vec::new();
    let mut after = None;
    loop {
        let page = store.page_plans(after, limit, statuses, None).await?;
        assert!(
            page.items.len() <= limit as usize,
            "a page respects its limit"
        );
        ids.extend(page.items.iter().map(|item| item.plan.id));
        match page.next {
            Some(next) => after = Some(next),
            None => return Ok(ids),
        }
    }
}

#[tokio::test]
async fn pages_cover_every_plan_once_in_list_order_even_on_tied_times() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    store.create_plans(drafts(7, WorkStatus::Pending)).await?;
    store.create_plan(new_plan("later")).await?;

    let listed: Vec<_> = store
        .list_plans()
        .await?
        .into_iter()
        .map(|p| p.id)
        .collect();
    assert_eq!(listed.len(), 8);
    for limit in [1, 2, 3, 8, 100] {
        assert_eq!(walk(&store, limit, None).await?, listed, "limit {limit}");
    }
    let exact = store.page_plans(None, 8, None, None).await?;
    assert_eq!(exact.items.len(), 8);
    assert_eq!(exact.next, None, "a full last page has no next");
    Ok(())
}

#[tokio::test]
async fn a_plan_created_between_pages_neither_repeats_nor_skips_a_row() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    store.create_plans(drafts(5, WorkStatus::Pending)).await?;
    let before: Vec<_> = store
        .list_plans()
        .await?
        .into_iter()
        .map(|p| p.id)
        .collect();

    let first = store.page_plans(None, 2, None, None).await?;
    store.create_plan(new_plan("mid-scroll")).await?;
    let mut seen: Vec<_> = first.items.iter().map(|item| item.plan.id).collect();
    let mut after = first.next;
    while let Some(key) = after {
        let page = store.page_plans(Some(key), 2, None, None).await?;
        seen.extend(page.items.iter().map(|item| item.plan.id));
        after = page.next;
    }
    assert_eq!(
        seen, before,
        "the new plan sorts before page one, so it is not in the walk"
    );
    Ok(())
}

#[tokio::test]
async fn a_page_carries_task_statuses_and_whole_table_counts() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    store.create_plans(drafts(3, WorkStatus::Completed)).await?;
    let open = store.create_plan(new_plan("open")).await?;
    let a = store.create_task(new_task(open.id, "a")).await?;
    let b = store.create_task(new_task(open.id, "b")).await?;
    store
        .update_task(
            b.id,
            TaskPatch {
                status: Some(WorkStatus::Completed),
                ..TaskPatch::default()
            },
        )
        .await?;

    let page = store.page_plans(None, 1, None, None).await?;
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].plan.id, open.id);
    assert_eq!(
        page.items[0].tasks,
        vec![(a.id, WorkStatus::Pending), (b.id, WorkStatus::Completed)],
        "tasks in run order"
    );
    assert_eq!(
        page.counts,
        vec![(WorkStatus::Completed, 3), (WorkStatus::Pending, 1)],
        "counts cover the whole table, not the page"
    );
    Ok(())
}

#[tokio::test]
async fn the_status_filter_pages_only_matching_plans() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    store.create_plans(drafts(4, WorkStatus::Completed)).await?;
    store.create_plans(drafts(3, WorkStatus::Blocked)).await?;
    store.create_plans(drafts(2, WorkStatus::Pending)).await?;

    let finished = walk(&store, 2, Some(&[WorkStatus::Completed])).await?;
    assert_eq!(finished.len(), 4);
    let stuck_or_new = walk(&store, 2, Some(&[WorkStatus::Blocked, WorkStatus::Pending])).await?;
    assert_eq!(stuck_or_new.len(), 5);
    assert!(
        walk(&store, 2, Some(&[])).await?.is_empty(),
        "no statuses, no plans"
    );

    let page = store
        .page_plans(None, 100, Some(&[WorkStatus::Blocked]), None)
        .await?;
    assert!(
        page.items
            .iter()
            .all(|item| item.plan.status == WorkStatus::Blocked)
    );
    assert_eq!(
        page.counts.iter().map(|(_, n)| n).sum::<u32>(),
        9,
        "counts ignore the filter"
    );
    Ok(())
}

fn named(title: &str, project: Option<ot_api::domain::ProjectId>) -> NewPlan {
    NewPlan {
        project_id: project,
        ..new_plan(title)
    }
}

/// Every plan title of a query, walked `limit` at a time.
async fn walk_titles(
    store: &Store,
    limit: u32,
    title: Option<&str>,
    sort: PlanSort,
) -> anyhow::Result<Vec<String>> {
    let mut titles = Vec::new();
    let mut after = None;
    loop {
        let page = store
            .query_plans(PlanPageQuery {
                after,
                limit,
                title: title.map(str::to_owned),
                sort,
                ..PlanPageQuery::default()
            })
            .await?;
        titles.extend(page.items.into_iter().map(|item| item.plan.plan_title()));
        match page.next {
            Some(next) => after = Some(next),
            None => return Ok(titles),
        }
    }
}

trait PlanTitle {
    fn plan_title(self) -> String;
}

impl PlanTitle for ot_api::domain::Plan {
    fn plan_title(self) -> String {
        self.title
    }
}

#[tokio::test]
async fn a_title_sort_pages_a_to_z_ignoring_case_and_ties() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    for title in ["banana", "Apple", "cherry", "apple", "Banana: split"] {
        store.create_plan(new_plan(title)).await?;
    }
    let titles = walk_titles(&store, 2, None, PlanSort::Title).await?;
    assert_eq!(titles.len(), 5, "every plan once");
    let lowered: Vec<_> = titles.iter().map(|t| t.to_lowercase()).collect();
    let mut sorted = lowered.clone();
    sorted.sort();
    assert_eq!(lowered, sorted);
    assert_eq!(titles.last().map(String::as_str), Some("cherry"));
    Ok(())
}

#[tokio::test]
async fn an_updated_sort_puts_the_latest_edit_first_and_pages_without_repeats() -> anyhow::Result<()>
{
    let (_dir, store) = store().await?;
    let mut ids = Vec::new();
    for title in ["a", "b", "c", "d"] {
        ids.push(store.create_plan(new_plan(title)).await?.id);
        tokio::time::sleep(std::time::Duration::from_millis(3)).await;
    }
    store
        .update_plan(
            ids[0],
            PlanPatch {
                summary: Patch::Set("touched".to_owned()),
                ..PlanPatch::default()
            },
        )
        .await?;
    let titles = walk_titles(&store, 3, None, PlanSort::Updated).await?;
    assert_eq!(titles, ["a", "d", "c", "b"]);
    let created = walk_titles(&store, 3, None, PlanSort::Created).await?;
    assert_eq!(created, ["d", "c", "b", "a"]);
    Ok(())
}

#[tokio::test]
async fn the_title_filter_matches_a_substring_ignoring_case_and_taking_wildcards_literally()
-> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    for title in [
        "Rust rebuild",
        "rusty nail",
        "100% done",
        "a_b",
        "axb",
        "plain",
    ] {
        store.create_plan(new_plan(title)).await?;
    }
    let mut rust = walk_titles(&store, 1, Some("RUST"), PlanSort::Title).await?;
    rust.sort();
    assert_eq!(rust, ["Rust rebuild", "rusty nail"]);
    assert_eq!(
        walk_titles(&store, 10, Some("%"), PlanSort::Title).await?,
        ["100% done"]
    );
    assert_eq!(
        walk_titles(&store, 10, Some("a_b"), PlanSort::Title).await?,
        ["a_b"],
        "an underscore is not a wildcard"
    );
    assert_eq!(
        walk_titles(&store, 10, Some("  "), PlanSort::Title)
            .await?
            .len(),
        6,
        "blank is no filter"
    );
    Ok(())
}

#[tokio::test]
async fn counts_follow_the_project_and_the_title_but_not_the_status_filter() -> anyhow::Result<()> {
    use ot_api::domain::NewProject;
    let (_dir, store) = store().await?;
    let apex = store
        .create_project(NewProject {
            name: "apex".to_owned(),
            ..NewProject::default()
        })
        .await?
        .project;
    store
        .create_plans(vec![
            PlanDraft {
                plan: named("search one", Some(apex.id)),
                status: Some(WorkStatus::Blocked),
                summary: None,
            },
            PlanDraft {
                plan: named("search two", Some(apex.id)),
                status: Some(WorkStatus::Pending),
                summary: None,
            },
            PlanDraft {
                plan: named("other", Some(apex.id)),
                status: Some(WorkStatus::Pending),
                summary: None,
            },
            PlanDraft {
                plan: named("search elsewhere", None),
                status: Some(WorkStatus::Blocked),
                summary: None,
            },
        ])
        .await?;
    let query = |project, title: Option<&str>, statuses| PlanPageQuery {
        limit: 10,
        project_id: project,
        title: title.map(str::to_owned),
        statuses,
        ..PlanPageQuery::default()
    };
    let total = |counts: &[(WorkStatus, u32)]| counts.iter().map(|(_, n)| n).sum::<u32>();

    let all = store.query_plans(query(None, None, None)).await?;
    assert_eq!(total(&all.counts), 4);
    let in_apex = store.query_plans(query(Some(apex.id), None, None)).await?;
    assert_eq!(total(&in_apex.counts), 3);
    let searched = store
        .query_plans(query(
            Some(apex.id),
            Some("search"),
            Some(vec![WorkStatus::Blocked]),
        ))
        .await?;
    assert_eq!(
        searched.counts,
        [(WorkStatus::Blocked, 1), (WorkStatus::Pending, 1)],
        "project and title narrow the counts, the status filter does not"
    );
    assert_eq!(searched.items.len(), 1);

    let unassigned = store
        .query_plans(PlanPageQuery {
            no_project: true,
            ..query(None, None, None)
        })
        .await?;
    assert_eq!(total(&unassigned.counts), 1, "counts follow the filter");
    assert_eq!(unassigned.items.len(), 1);
    assert_eq!(unassigned.items[0].plan.project_id, None);
    let none_in_apex = store
        .query_plans(PlanPageQuery {
            no_project: true,
            ..query(Some(apex.id), None, None)
        })
        .await?;
    assert!(none_in_apex.items.is_empty());
    let paged = store
        .query_plans(PlanPageQuery {
            no_project: true,
            limit: 1,
            ..query(None, None, None)
        })
        .await?;
    assert_eq!(paged.next, None, "a keyset page of the filter ends with it");
    Ok(())
}

#[tokio::test]
async fn the_repository_filter_keeps_the_plans_that_run_there_alone_and_with_a_project()
-> anyhow::Result<()> {
    use ot_api::domain::{NewProject, NewRepository};
    let (_dir, store) = store().await?;
    let apex = store
        .register_repository(NewRepository {
            name: "apex".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    let web = store
        .register_repository(NewRepository {
            name: "web".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    let platform = store
        .create_project(NewProject {
            name: "platform".to_owned(),
            ..NewProject::default()
        })
        .await?
        .project;
    store.link_repository(platform.id, apex.id).await?;
    let plan =
        |title: &str, project, repository: Option<&ot_api::domain::Repository>, status| PlanDraft {
            plan: NewPlan {
                project_id: project,
                repository_id: repository.map(|r| r.id.to_string()),
                ..new_plan(title)
            },
            status: Some(status),
            summary: None,
        };
    store
        .create_plans(vec![
            plan(
                "apex in platform",
                Some(platform.id),
                Some(&apex),
                WorkStatus::Blocked,
            ),
            plan("apex alone", None, Some(&apex), WorkStatus::Pending),
            plan("web alone", None, Some(&web), WorkStatus::Pending),
            plan(
                "platform, no repository",
                Some(platform.id),
                None,
                WorkStatus::Pending,
            ),
            plan("nowhere", None, None, WorkStatus::Pending),
        ])
        .await?;
    let query = |project, repository| PlanPageQuery {
        limit: 10,
        project_id: project,
        repository_id: repository,
        sort: PlanSort::Title,
        ..PlanPageQuery::default()
    };
    let titles = |page: &ot_store::PlanPageRows| {
        page.items
            .iter()
            .map(|i| i.plan.title.clone())
            .collect::<Vec<_>>()
    };

    let in_apex = store.query_plans(query(None, Some(apex.id))).await?;
    assert_eq!(titles(&in_apex), ["apex alone", "apex in platform"]);
    assert_eq!(
        in_apex.counts,
        [(WorkStatus::Blocked, 1), (WorkStatus::Pending, 1)],
        "the counts follow the repository filter"
    );
    let in_web = store.query_plans(query(None, Some(web.id))).await?;
    assert_eq!(titles(&in_web), ["web alone"]);
    assert_eq!(in_web.counts, [(WorkStatus::Pending, 1)]);

    let both = store
        .query_plans(query(Some(platform.id), Some(apex.id)))
        .await?;
    assert_eq!(titles(&both), ["apex in platform"], "both filters apply");
    assert_eq!(both.counts, [(WorkStatus::Blocked, 1)]);
    let neither = store
        .query_plans(query(Some(platform.id), Some(web.id)))
        .await?;
    assert!(neither.items.is_empty());
    assert!(neither.counts.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_row_carries_its_task_titles_and_newest_run() -> anyhow::Result<()> {
    use ot_api::domain::RunStatus;
    let (_dir, store) = store().await?;
    let plan = store.create_plan(new_plan("p")).await?;
    let bare = store.create_plan(new_plan("bare")).await?;
    store.create_task(new_task(plan.id, "first task")).await?;
    store.create_task(new_task(plan.id, "second task")).await?;
    let old = store
        .register_run(plan.id, "claude".into(), None, "plan/old".to_owned())
        .await?;
    store
        .settle_run(old.id, RunStatus::Failed, None, None, None, None)
        .await?;
    tokio::time::sleep(std::time::Duration::from_millis(3)).await;
    store
        .register_run(plan.id, "claude".into(), None, "plan/new".to_owned())
        .await?;

    let page = store
        .query_plans(PlanPageQuery {
            limit: 10,
            ..PlanPageQuery::default()
        })
        .await?;
    let item = |id| page.items.iter().find(|i| i.plan.id == id);
    let row = item(plan.id).ok_or_else(|| anyhow::anyhow!("row"))?;
    assert_eq!(row.task_titles, ["first task", "second task"]);
    assert_eq!(row.tasks.len(), 2);
    let run = row
        .latest_run
        .clone()
        .ok_or_else(|| anyhow::anyhow!("run"))?;
    assert_eq!(
        (run.status, run.branch.as_deref()),
        (RunStatus::InProgress, Some("plan/new"))
    );
    let bare = item(bare.id).ok_or_else(|| anyhow::anyhow!("row"))?;
    assert_eq!((bare.latest_run.clone(), bare.task_titles.len()), (None, 0));
    Ok(())
}

#[tokio::test]
async fn a_cursor_of_another_sort_is_refused() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan = store.create_plan(new_plan("p")).await?;
    let result = store
        .query_plans(PlanPageQuery {
            after: Some(PlanKey::Title("p".to_owned(), plan.id)),
            limit: 5,
            sort: PlanSort::Created,
            ..PlanPageQuery::default()
        })
        .await;
    assert!(matches!(result, Err(StoreError::Invalid(_))), "{result:?}");
    Ok(())
}

async fn status_of(
    store: &Store,
    id: ot_api::domain::TaskId,
    status: WorkStatus,
) -> anyhow::Result<()> {
    store.update_task(id, TaskPatch::status(status)).await?;
    Ok(())
}

#[tokio::test]
async fn next_task_prefers_in_progress_over_a_lower_sort_order() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan = store.create_plan(new_plan("next")).await?;
    let first = store.create_task(new_task(plan.id, "first")).await?;
    let second = store.create_task(new_task(plan.id, "second")).await?;
    let third = store.create_task(new_task(plan.id, "third")).await?;
    assert_eq!(
        store.next_task(plan.id).await?.task.map(|t| t.id),
        Some(first.id)
    );

    status_of(&store, second.id, WorkStatus::InProgress).await?;
    status_of(&store, third.id, WorkStatus::Queued).await?;
    let next = store.next_task(plan.id).await?;
    assert_eq!(next.task.map(|t| t.id), Some(second.id));
    assert_eq!(next.open_count, 3);
    Ok(())
}

#[tokio::test]
async fn next_task_returns_a_task_inserted_between_two_open_ones() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan = store.create_plan(new_plan("between")).await?;
    let first = store.create_task(new_task(plan.id, "first")).await?;
    let last = store.create_task(new_task(plan.id, "last")).await?;
    let mut mid = new_task(plan.id, "middle");
    mid.sort_order = Some(first.sort_order + 1);
    assert!(first.sort_order + 1 < last.sort_order);
    let mid = store.create_task(mid).await?;

    assert_eq!(
        store.next_task(plan.id).await?.task.map(|t| t.id),
        Some(first.id)
    );
    status_of(&store, first.id, WorkStatus::Completed).await?;
    let next = store.next_task(plan.id).await?;
    assert_eq!(next.task.map(|t| t.id), Some(mid.id));
    assert_eq!(next.open_count, 2);
    Ok(())
}

#[tokio::test]
async fn next_task_is_none_when_nothing_is_open() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan = store.create_plan(new_plan("closed")).await?;
    let done = store.create_task(new_task(plan.id, "done")).await?;
    let blocked = store.create_task(new_task(plan.id, "blocked")).await?;
    let backlog = store.create_task(new_task(plan.id, "backlog")).await?;
    status_of(&store, done.id, WorkStatus::Completed).await?;
    status_of(&store, blocked.id, WorkStatus::Blocked).await?;
    status_of(&store, backlog.id, WorkStatus::Backlog).await?;

    let next = store.next_task(plan.id).await?;
    assert_eq!(next.task, None);
    assert_eq!(next.open_count, 0);
    Ok(())
}
