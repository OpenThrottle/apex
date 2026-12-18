//! Plans and tasks, complete: the v1 fields, delete, reorder and the COMPLETED guard, through a
//! real `otd`.

use crate::common::{Daemon, Timing, is_code, plan_ids, plan_with_tasks};
use ot_client::domain::{
    NewPlan, NewPlanTag, NewRepository, NewTask, Patch, PlanDraft, PlanId, PlanPatch, TaskDraft,
    TaskId, TaskPatch, WorkStatus,
};
use ot_client::{Cursor, OtApiClient, codes};
use serde_json::json;

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

#[tokio::test]
async fn the_v1_fields_travel_the_wire_and_patch_three_ways() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let repo = client
        .repository_register(NewRepository {
            name: "repo-1".to_owned(),
            ..NewRepository::default()
        })
        .await?
        .id
        .to_string();

    let plan = client
        .plan_create(NewPlan {
            title: "p".to_owned(),
            author: "visormatt".to_owned(),
            category: "spike".to_owned(),
            assignee: Some("visormatt".to_owned()),
            run_config: Some(json!({ "version": 1, "run": { "model": "opus" } })),
            job_run_hooks: Some(json!({ "hooks": [] })),
            repository_id: Some(repo.clone()),
            ..NewPlan::default()
        })
        .await?;
    assert_eq!(client.plan_get(plan.id).await?, Some(plan.clone()));
    assert_eq!(plan.repository_id.as_deref(), Some(repo.as_str()));

    // Absent keeps, null clears, a value sets.
    let patched = client
        .plan_update(
            plan.id,
            PlanPatch {
                assignee: Patch::Clear,
                run_config: Patch::Set(json!({ "version": 2 })),
                ..PlanPatch::default()
            },
        )
        .await?;
    assert_eq!(patched.assignee, None);
    assert_eq!(patched.run_config, Some(json!({ "version": 2 })));
    assert_eq!(patched.job_run_hooks, Some(json!({ "hooks": [] })));
    assert_eq!(patched.repository_id.as_deref(), Some(repo.as_str()));
    let cleared = client
        .plan_update(
            plan.id,
            PlanPatch {
                job_run_hooks: Patch::Clear,
                repository_id: Patch::Clear,
                ..PlanPatch::default()
            },
        )
        .await?;
    assert_eq!((cleared.job_run_hooks, cleared.repository_id), (None, None));

    let parent = client.task_create(NewTask::new(plan.id, "parent")).await?;
    let task = client
        .task_create(NewTask {
            assignee: Some("visormatt".to_owned()),
            requirements: vec!["builds".into(), "has tests".into()],
            wave: Some(1),
            parent_task_id: Some(parent.id),
            skill_slug: Some("ot-plans".to_owned()),
            ..NewTask::new(plan.id, "child")
        })
        .await?;
    assert_eq!(client.task_get(task.id).await?, Some(task.clone()));
    assert_eq!(task.requirements, ["builds", "has tests"]);
    assert_eq!(task.parent_task_id, Some(parent.id));

    let patched = client
        .task_update(
            task.id,
            TaskPatch {
                requirements: Some(vec![]),
                wave: Patch::Set(3),
                skill_slug: Patch::Clear,
                assignee: Patch::Clear,
                ..TaskPatch::default()
            },
        )
        .await?;
    assert_eq!(
        (
            patched.requirements.len(),
            patched.wave,
            patched.skill_slug,
            patched.assignee
        ),
        (0, Some(3), None, None)
    );
    assert_eq!(patched.parent_task_id, Some(parent.id), "absent is kept");
    let cleared = client
        .task_update(
            task.id,
            TaskPatch {
                wave: Patch::Clear,
                parent_task_id: Patch::Clear,
                ..TaskPatch::default()
            },
        )
        .await?;
    assert_eq!((cleared.wave, cleared.parent_task_id), (None, None));
    Ok(())
}

#[tokio::test]
async fn bad_task_fields_are_invalid_not_internal() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let (plan, tasks) = plan_with_tasks(&client, 1).await?;
    let (_, elsewhere) = plan_with_tasks(&client, 1).await?;

    for wave in [0, -1] {
        let created = client
            .task_create(NewTask {
                wave: Some(wave),
                ..NewTask::new(plan.id, "w")
            })
            .await;
        assert!(
            is_code(&created, codes::INVALID),
            "wave {wave}: {created:?}"
        );
        let updated = client
            .task_update(
                tasks[0].id,
                TaskPatch {
                    wave: Patch::Set(wave),
                    ..TaskPatch::default()
                },
            )
            .await;
        assert!(
            is_code(&updated, codes::INVALID),
            "wave {wave}: {updated:?}"
        );
    }
    let foreign_parent = client
        .task_create(NewTask {
            parent_task_id: Some(elsewhere[0].id),
            ..NewTask::new(plan.id, "x")
        })
        .await;
    assert!(
        is_code(&foreign_parent, codes::INVALID),
        "{foreign_parent:?}"
    );
    let ghost_parent = client
        .task_create(NewTask {
            parent_task_id: Some(TaskId::new_v7()),
            ..NewTask::new(plan.id, "x")
        })
        .await;
    assert!(is_code(&ghost_parent, codes::NOT_FOUND), "{ghost_parent:?}");
    Ok(())
}

#[tokio::test]
async fn delete_removes_a_plan_with_its_tasks_and_a_task_alone() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let (plan, tasks) = plan_with_tasks(&client, 2).await?;

    client.task_delete(tasks[0].id).await?;
    assert_eq!(client.task_get(tasks[0].id).await?, None);
    assert_eq!(client.task_list_by_plan(plan.id).await?.len(), 1);
    let again = client.task_delete(tasks[0].id).await;
    assert!(is_code(&again, codes::NOT_FOUND), "{again:?}");

    client.plan_delete(plan.id).await?;
    assert_eq!(client.plan_get(plan.id).await?, None);
    assert_eq!(
        client.task_get(tasks[1].id).await?,
        None,
        "tasks go with the plan"
    );
    assert!(!plan_ids(&client).await?.contains(&plan.id));
    let again = client.plan_delete(plan.id).await;
    assert!(is_code(&again, codes::NOT_FOUND), "{again:?}");
    Ok(())
}

#[tokio::test]
async fn reorder_returns_the_new_order_a_thousand_apart() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let (plan, tasks) = plan_with_tasks(&client, 3).await?;
    let [a, b, c] = [tasks[0].id, tasks[1].id, tasks[2].id];

    let reordered = client.task_reorder(plan.id, vec![c, a, b]).await?;
    assert_eq!(
        reordered.iter().map(|t| t.id).collect::<Vec<_>>(),
        [c, a, b]
    );
    assert_eq!(
        reordered.iter().map(|t| t.sort_order).collect::<Vec<_>>(),
        [1000, 2000, 3000]
    );
    assert_eq!(client.task_list_by_plan(plan.id).await?, reordered);

    for bad in [vec![c, a], vec![c, a, b, b], vec![c, a, TaskId::new_v7()]] {
        let refused = client.task_reorder(plan.id, bad).await;
        assert!(is_code(&refused, codes::INVALID), "{refused:?}");
    }
    assert_eq!(
        client.task_list_by_plan(plan.id).await?,
        reordered,
        "unchanged"
    );
    let ghost = client.task_reorder(PlanId::new_v7(), vec![]).await;
    assert!(is_code(&ghost, codes::NOT_FOUND), "{ghost:?}");
    Ok(())
}

#[tokio::test]
async fn a_plan_refuses_completed_while_a_task_is_unresolved() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let (plan, tasks) = plan_with_tasks(&client, 2).await?;
    let complete = PlanPatch {
        status: Some(WorkStatus::Completed),
        ..PlanPatch::default()
    };

    let refused = client.plan_update(plan.id, complete.clone()).await;
    assert!(is_code(&refused, codes::INVALID), "{refused:?}");
    assert_eq!(
        client.plan_get(plan.id).await?.map(|p| p.status),
        Some(WorkStatus::Pending)
    );

    client
        .task_update(tasks[0].id, TaskPatch::status(WorkStatus::Completed))
        .await?;
    let still = client.plan_update(plan.id, complete.clone()).await;
    assert!(
        is_code(&still, codes::INVALID),
        "one task is still PENDING: {still:?}"
    );

    client
        .task_update(tasks[1].id, TaskPatch::status(WorkStatus::Skipped))
        .await?;
    let done = client.plan_update(plan.id, complete).await?;
    assert_eq!(done.status, WorkStatus::Completed);
    assert!(done.completed_at.is_some());
    Ok(())
}

#[tokio::test]
async fn author_and_category_patch_on_a_plan_and_category_on_a_task() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let (plan, tasks) = plan_with_tasks(&client, 1).await?;

    let patched = client
        .plan_update(
            plan.id,
            PlanPatch {
                author: Some("someone".to_owned()),
                category: Some("epic".to_owned()),
                ..PlanPatch::default()
            },
        )
        .await?;
    assert_eq!(
        (patched.author.as_str(), patched.category.as_str()),
        ("someone", "epic")
    );
    // Absent keeps them.
    let kept = client.plan_update(plan.id, PlanPatch::default()).await?;
    assert_eq!(
        (kept.author.as_str(), kept.category.as_str()),
        ("someone", "epic")
    );
    let blank = client
        .plan_update(
            plan.id,
            PlanPatch {
                author: Some(" ".to_owned()),
                ..PlanPatch::default()
            },
        )
        .await;
    assert!(is_code(&blank, codes::INVALID), "{blank:?}");

    let task = client
        .task_update(
            tasks[0].id,
            TaskPatch {
                category: Patch::Set("infra".to_owned()),
                ..TaskPatch::default()
            },
        )
        .await?;
    assert_eq!(task.category.as_deref(), Some("infra"));
    let cleared = client
        .task_update(
            task.id,
            TaskPatch {
                category: Patch::Clear,
                ..TaskPatch::default()
            },
        )
        .await?;
    assert_eq!(cleared.category, None);
    Ok(())
}

fn plan_draft(title: &str) -> PlanDraft {
    PlanDraft {
        plan: NewPlan {
            title: title.to_owned(),
            author: "visormatt".to_owned(),
            category: "spike".to_owned(),
            ..NewPlan::default()
        },
        status: None,
        summary: None,
    }
}

fn task_draft(plan_id: PlanId, title: &str) -> TaskDraft {
    TaskDraft {
        task: NewTask::new(plan_id, title),
        status: None,
        summary: None,
    }
}

#[tokio::test]
async fn batch_creates_are_all_or_nothing() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;

    let plans = client
        .plan_create_many(vec![
            plan_draft("a"),
            PlanDraft {
                status: Some(WorkStatus::Blocked),
                summary: Some("why".to_owned()),
                ..plan_draft("b")
            },
        ])
        .await?;
    assert_eq!(plans.len(), 2);
    assert_eq!(plans[1].status, WorkStatus::Blocked);
    assert_eq!(plans[1].summary.as_deref(), Some("why"));

    // A blank title in the middle is refused and nothing before it is kept.
    let refused = client
        .plan_create_many(vec![plan_draft("c"), plan_draft(" "), plan_draft("d")])
        .await;
    assert!(is_code(&refused, codes::INVALID), "{refused:?}");
    assert_eq!(plan_ids(&client).await?.len(), 2);

    let plan = plans[0].clone();
    let tasks = client
        .task_create_many(vec![task_draft(plan.id, "one"), task_draft(plan.id, "two")])
        .await?;
    let orders: Vec<_> = tasks.iter().map(|t| t.sort_order).collect();
    assert_eq!(orders, vec![1000, 2000]);

    // The last task is for a plan that does not exist: the first two are not kept.
    let missing = client
        .task_create_many(vec![
            task_draft(plan.id, "three"),
            task_draft(plan.id, "four"),
            task_draft(PlanId::new_v7(), "orphan"),
        ])
        .await;
    assert!(is_code(&missing, codes::NOT_FOUND), "{missing:?}");
    let bad_wave = client
        .task_create_many(vec![
            task_draft(plan.id, "five"),
            TaskDraft {
                task: NewTask {
                    wave: Some(0),
                    ..NewTask::new(plan.id, "six")
                },
                ..task_draft(plan.id, "six")
            },
        ])
        .await;
    assert!(is_code(&bad_wave, codes::INVALID), "{bad_wave:?}");
    let titles: Vec<_> = client
        .task_list_by_plan(plan.id)
        .await?
        .into_iter()
        .map(|t| t.title)
        .collect();
    assert_eq!(titles, vec!["one", "two"]);
    Ok(())
}

#[tokio::test]
async fn plan_tags_travel_the_wire_with_create_and_create_many() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;

    let tagged = |title: &str, tags: &[&str]| NewPlan {
        title: title.to_owned(),
        author: "tester".to_owned(),
        category: "feature".to_owned(),
        tags: tags.iter().copied().map(NewPlanTag::new).collect(),
        ..NewPlan::default()
    };
    let one = client.plan_create(tagged("one", &["follow-up"])).await?;
    let tags = client.plan_tags(one.id).await?;
    assert_eq!(
        serde_json::to_value(&tags)?,
        json!([{ "tag": "follow-up", "dimension": "domain", "source": "agent" }])
    );

    let many = client
        .plan_create_many(vec![
            PlanDraft {
                plan: tagged("a", &["x", "y"]),
                status: None,
                summary: None,
            },
            plan_draft("b"),
        ])
        .await?;
    assert_eq!(client.plan_tags(many[0].id).await?.len(), 2);
    assert!(client.plan_tags(many[1].id).await?.is_empty());
    assert!(client.plan_tags(PlanId::new_v7()).await?.is_empty());

    // An invalid tag is INVALID on the wire, and nothing is created.
    let before = plan_ids(&client).await?.len();
    let refused = client.plan_create(tagged("bad", &["Not A Slug"])).await;
    assert!(is_code(&refused, codes::INVALID), "{refused:?}");
    let refused = client
        .plan_create_many(vec![
            PlanDraft {
                plan: tagged("c", &["ok"]),
                status: None,
                summary: None,
            },
            PlanDraft {
                plan: tagged("d", &["no_good"]),
                status: None,
                summary: None,
            },
        ])
        .await;
    assert!(is_code(&refused, codes::INVALID), "{refused:?}");
    assert_eq!(plan_ids(&client).await?.len(), before);
    Ok(())
}

#[tokio::test]
async fn plan_page_walks_every_plan_over_the_socket_and_refuses_a_bad_cursor() -> anyhow::Result<()>
{
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;

    let mut drafts: Vec<_> = (0..5).map(|i| plan_draft(&format!("p{i}"))).collect();
    drafts[0].status = Some(WorkStatus::Blocked);
    let mut created = client.plan_create_many(drafts).await?;
    created.sort_by_key(|p| std::cmp::Reverse((p.created_at, p.id)));
    let listed: Vec<_> = created.iter().map(|p| p.id).collect();
    let first = created[0].clone();
    let task = client
        .task_create(NewTask::new(first.id, "only task"))
        .await?;

    let mut walked = Vec::new();
    let mut after = None;
    loop {
        let page = client
            .plan_page(after, Some(2), None, None, None, None, None, None)
            .await?;
        assert!(page.page.items.len() <= 2);
        assert_eq!(
            page.counts,
            vec![(WorkStatus::Blocked, 1), (WorkStatus::Pending, 4)]
        );
        for item in &page.page.items {
            let want = if item.plan.id == first.id {
                vec![(task.id, WorkStatus::Pending)]
            } else {
                Vec::new()
            };
            assert_eq!(item.tasks, want, "each plan carries its own tasks");
        }
        walked.extend(page.page.items.iter().map(|item| item.plan.id));
        match page.page.next {
            Some(next) => after = Some(next),
            None => break,
        }
    }
    assert_eq!(
        walked, listed,
        "the pages are the list, in order, once each"
    );

    let blocked = client
        .plan_page(
            None,
            None,
            Some(vec![WorkStatus::Blocked]),
            None,
            None,
            None,
            None,
            None,
        )
        .await?;
    assert_eq!(blocked.page.items.len(), 1);
    assert_eq!(blocked.page.next, None);

    let bad: Cursor = serde_json::from_value(json!("not-a-cursor"))?;
    let refused = client
        .plan_page(Some(bad), None, None, None, None, None, None, None)
        .await;
    assert!(is_code(&refused, codes::INVALID), "{refused:?}");
    Ok(())
}

#[tokio::test]
async fn tasks_list_by_category_across_plans() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let plan = |title: &str| NewPlan {
        title: title.to_owned(),
        author: "visormatt".to_owned(),
        category: "spike".to_owned(),
        ..NewPlan::default()
    };
    let draft =
        |plan_id: PlanId, title: &str, category: &str, status: Option<WorkStatus>| TaskDraft {
            task: NewTask {
                category: Some(category.to_owned()),
                ..NewTask::new(plan_id, title)
            },
            status,
            summary: None,
        };
    let older = client.plan_create(plan("older")).await?;
    let newer = client.plan_create(plan("newer")).await?;
    client
        .task_create_many(vec![
            draft(older.id, "o1", "infra", None),
            draft(older.id, "o2", "docs", None),
            draft(older.id, "o3", "INFRA", Some(WorkStatus::Completed)),
        ])
        .await?;
    client
        .task_create_many(vec![
            draft(newer.id, "n1", "Infra", Some(WorkStatus::Completed)),
            draft(newer.id, "n2", "infra", None),
        ])
        .await?;
    let titles = |tasks: Vec<ot_client::domain::Task>| -> Vec<String> {
        tasks.into_iter().map(|task| task.title).collect()
    };

    // Any case, a padded argument; the newer plan first, each plan's in run order.
    let all = client
        .task_list_by_category(" iNfRa ".to_owned(), None, None, None)
        .await?;
    assert_eq!(titles(all), ["n1", "n2", "o1", "o3"]);

    let in_older = client
        .task_list_by_category("infra".to_owned(), Some(older.id), None, None)
        .await?;
    assert_eq!(titles(in_older), ["o1", "o3"]);
    let completed = client
        .task_list_by_category("infra".to_owned(), None, Some(WorkStatus::Completed), None)
        .await?;
    assert_eq!(titles(completed), ["n1", "o3"]);
    let both = client
        .task_list_by_category(
            "infra".to_owned(),
            Some(newer.id),
            Some(WorkStatus::Pending),
            None,
        )
        .await?;
    assert_eq!(titles(both), ["n2"]);
    let none = client
        .task_list_by_category("nope".to_owned(), None, None, None)
        .await?;
    assert!(none.is_empty());

    // The limit: 0 is raised to 1, two is two, and anything over the maximum is the maximum.
    let one = client
        .task_list_by_category("infra".to_owned(), None, None, Some(0))
        .await?;
    assert_eq!(titles(one), ["n1"]);
    let two = client
        .task_list_by_category("infra".to_owned(), None, None, Some(2))
        .await?;
    assert_eq!(titles(two), ["n1", "n2"]);
    let bulk = client.plan_create(plan("bulk")).await?;
    let max = ot_client::TASK_BY_CATEGORY_MAX as usize;
    client
        .task_create_many(
            (0..=max)
                .map(|n| draft(bulk.id, &format!("b{n}"), "bulk", None))
                .collect(),
        )
        .await?;
    let defaulted = client
        .task_list_by_category("bulk".to_owned(), None, None, None)
        .await?;
    assert_eq!(
        defaulted.len(),
        ot_client::TASK_BY_CATEGORY_DEFAULT as usize
    );
    let clamped = client
        .task_list_by_category("bulk".to_owned(), None, None, Some(u32::MAX))
        .await?;
    assert_eq!(clamped.len(), max);
    Ok(())
}
