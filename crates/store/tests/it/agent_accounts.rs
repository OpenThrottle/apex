//! `agent_accounts` and the turn and session columns that point at it, against a real SQLite file.

use ot_api::domain::{
    AgentAccountIdentity, ChatAccess, CheckoutId, CredentialKind, NewChat, NewChatTurn, NewPlan,
    NewTask, TurnStatus,
};
use ot_store::Store;

async fn store() -> anyhow::Result<(tempfile::TempDir, Store)> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    Ok((dir, store))
}

fn claude(email: &str, plan: Option<&str>) -> AgentAccountIdentity {
    AgentAccountIdentity {
        provider: "claude".to_owned(),
        external_account_id: format!("org-1:{email}"),
        credential_kind: CredentialKind::Subscription,
        email: Some(email.to_owned()),
        org_id: Some("org-1".to_owned()),
        org_name: Some("Org".to_owned()),
        plan: plan.map(str::to_owned),
    }
}

#[tokio::test]
async fn upserting_the_same_login_keeps_its_id_and_first_seen_and_refreshes_the_rest()
-> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let first = store
        .upsert_agent_account(&claude("you@org.com", Some("pro")))
        .await?;
    assert_eq!(first.first_seen_at, first.last_seen_at);
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;

    // The same (provider, external id): the plan moves on, and a sighting that reports no email
    // or organisation does not erase the ones known.
    let mut again = claude("you@org.com", Some("max"));
    again.email = None;
    again.org_name = None;
    let second = store.upsert_agent_account(&again).await?;
    assert_eq!(second.id, first.id);
    assert_eq!(second.first_seen_at, first.first_seen_at);
    assert!(second.last_seen_at > first.last_seen_at);
    assert_eq!(second.plan.as_deref(), Some("max"));
    assert_eq!(second.email.as_deref(), Some("you@org.com"));
    assert_eq!(second.org_name.as_deref(), Some("Org"));
    assert_eq!(store.list_agent_accounts().await?.len(), 1);
    assert_eq!(store.get_agent_account(first.id).await?, Some(second));

    // Another login of the same provider, and the same id under another provider, are new rows.
    let other = store
        .upsert_agent_account(&claude("them@org.com", None))
        .await?;
    assert_ne!(other.id, first.id);
    let mut codex = claude("you@org.com", None);
    codex.provider = "codex".to_owned();
    assert_ne!(store.upsert_agent_account(&codex).await?.id, first.id);
    assert_eq!(store.list_agent_accounts().await?.len(), 3);
    Ok(())
}

#[tokio::test]
async fn a_started_turn_carries_its_account_and_an_unattributed_one_stays_null()
-> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat = store
        .create_chat(NewChat {
            id: None,
            title: "t".to_owned(),
            title_set_by_user: true,
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: vec![CheckoutId::new_v7()],
        })
        .await?;
    let send = |prompt: &str| NewChatTurn {
        chat_id: chat.id,
        prompt: prompt.to_owned(),
        model: None,
        effort: None,
        access: ChatAccess::Supervised,
        targets: Vec::new(),
        enqueue: false,
        subject: None,
        attachments: Vec::new(),
    };

    let billed = store.send_chat_turn(send("one")).await?;
    assert_eq!(billed.agent_account, None, "queued turns bill nothing yet");
    let identity = claude("you@org.com", Some("max"));
    let started = store
        .start_chat_turn_with_account(billed.id, Some(&identity))
        .await?;
    let account = started.agent_account.clone().expect("account");
    assert_eq!(account.label(), "Claude Max: you@org.com");
    store
        .finish_chat_turn(billed.id, TurnStatus::Completed, None, None)
        .await?;

    let unattributed = store.send_chat_turn(send("two")).await?;
    let started = store
        .start_chat_turn_with_account(unattributed.id, None)
        .await?;
    assert_eq!(started.agent_account, None);
    store
        .finish_chat_turn(unattributed.id, TurnStatus::Completed, None, None)
        .await?;

    // Every read path joins the account in, and only the first turn has one.
    let listed = store.list_chat_turns(chat.id).await?;
    assert_eq!(listed[0].agent_account.as_ref(), Some(&account));
    assert_eq!(listed[1].agent_account, None);
    let page = store.page_chat_turns(chat.id, None, 10).await?;
    assert_eq!(page.turns[0].0.agent_account.as_ref(), Some(&account));
    // The live turn event carries it.
    assert_eq!(
        store
            .get_chat_turn(billed.id)
            .await?
            .and_then(|t| t.agent_account),
        Some(account)
    );
    assert_eq!(store.list_agent_accounts().await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_task_session_carries_its_account_and_the_run_shows_the_latest() -> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let plan = store
        .create_plan(NewPlan {
            title: "p".to_owned(),
            author: "a".to_owned(),
            category: "c".to_owned(),
            ..NewPlan::default()
        })
        .await?;
    let one = store.create_task(NewTask::new(plan.id, "one")).await?;
    let two = store.create_task(NewTask::new(plan.id, "two")).await?;
    let run = store
        .register_run(plan.id, "claude".to_owned(), None::<String>, None::<String>)
        .await?;
    assert_eq!(run.agent_account, None);

    let session = store
        .begin_task_session_with_account(
            plan.id,
            one.id,
            None,
            Some(&claude("you@org.com", Some("max"))),
        )
        .await?;
    let account = session.agent_account.clone().expect("account");
    assert_eq!(
        store.get_run(run.id).await?.and_then(|r| r.agent_account),
        Some(account.clone())
    );

    // An unattributed session, begun with the plain call, leaves the column null: and the run
    // still shows the account of the latest session that has one.
    tokio::time::sleep(std::time::Duration::from_millis(3)).await;
    let plain = store.begin_task_session(plan.id, two.id, None).await?;
    assert_eq!(plain.agent_account, None);
    let sessions = store.list_sessions(plan.id).await?;
    assert_eq!(sessions[0].agent_account.as_ref(), Some(&account));
    assert_eq!(sessions[1].agent_account, None);
    assert_eq!(
        store
            .list_runs(plan.id)
            .await?
            .first()
            .and_then(|r| r.agent_account.clone()),
        Some(account)
    );
    Ok(())
}

#[tokio::test]
async fn an_account_attached_after_the_start_stamps_the_turn_and_the_session_once()
-> anyhow::Result<()> {
    let (_dir, store) = store().await?;
    let chat = store
        .create_chat(NewChat {
            id: None,
            title: "t".to_owned(),
            title_set_by_user: true,
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: vec![CheckoutId::new_v7()],
        })
        .await?;
    let turn = store
        .send_chat_turn(NewChatTurn {
            chat_id: chat.id,
            prompt: "one".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
            enqueue: false,
            subject: None,
            attachments: Vec::new(),
        })
        .await?;
    store.start_chat_turn(turn.id).await?;
    // The probe answers after the turn already settled: the turn still billed that account.
    store
        .finish_chat_turn(turn.id, TurnStatus::Completed, None, None)
        .await?;
    let stamped = store
        .attach_chat_turn_account(turn.id, &claude("you@org.com", Some("max")))
        .await?;
    let account = stamped.agent_account.clone().expect("account");
    assert_eq!(stamped.status, TurnStatus::Completed);
    // A second answer never replaces the first.
    let again = store
        .attach_chat_turn_account(turn.id, &claude("them@org.com", None))
        .await?;
    assert_eq!(again.agent_account.as_ref(), Some(&account));
    assert_eq!(
        store
            .get_chat_turn(turn.id)
            .await?
            .and_then(|t| t.agent_account),
        Some(account)
    );

    let plan = store
        .create_plan(NewPlan {
            title: "p".to_owned(),
            author: "a".to_owned(),
            category: "c".to_owned(),
            ..NewPlan::default()
        })
        .await?;
    let task = store.create_task(NewTask::new(plan.id, "one")).await?;
    let run = store
        .register_run(plan.id, "claude".to_owned(), None::<String>, None::<String>)
        .await?;
    let session = store.begin_task_session(plan.id, task.id, None).await?;
    assert_eq!(session.agent_account, None);
    let stamped = store
        .attach_session_account(session.id, &claude("you@org.com", Some("max")))
        .await?;
    let account = stamped.agent_account.clone().expect("account");
    let again = store
        .attach_session_account(session.id, &claude("them@org.com", None))
        .await?;
    assert_eq!(again.agent_account.as_ref(), Some(&account));
    assert_eq!(
        store.get_run(run.id).await?.and_then(|r| r.agent_account),
        Some(account)
    );
    // The refused second answers were never recorded either.
    assert_eq!(store.list_agent_accounts().await?.len(), 1);
    Ok(())
}
