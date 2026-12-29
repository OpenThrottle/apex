//! Project context (plan 3ec070a7) through a real `otd`: `project.context.*` and
//! `plan.context.*`.

use crate::common::{Daemon, Timing, is_code};
use ot_client::domain::{
    AvatarMime, CONTEXT_IMAGE_MAX_BYTES, CONTEXT_TEXT_MAX_BYTES, ChatId, CheckoutKind,
    ContextCreator, ContextItem, ContextItemId, ContextItemPatch, ContextKind, ContextOverrideMode,
    ContextOwner, ContextSource, ContextSourceKind, NewCheckout, NewContextItem, NewContextSource,
    NewPlan, NewProject, NewRepository, Patch, PlanContextOverride, PlanId, ProjectId,
    RepositoryId,
};
use ot_client::{
    AgentWork, Base64Bytes, Client, ClientError, Conflict, ContextItemSummary,
    ContextSourceSummary, OtApiClient, PlanContext, codes,
};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

const PNG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

async fn project(client: &Client, name: &str) -> anyhow::Result<ProjectId> {
    let new = NewProject {
        name: name.to_owned(),
        ..NewProject::default()
    };
    Ok(client.project_create(new).await?.project.id)
}

async fn repository(client: &Client, name: &str) -> anyhow::Result<RepositoryId> {
    let new = NewRepository {
        name: name.to_owned(),
        ..NewRepository::default()
    };
    Ok(client.repository_register(new).await?.id)
}

async fn plan(client: &Client, project_id: Option<ProjectId>) -> anyhow::Result<PlanId> {
    let new = NewPlan {
        title: "p".to_owned(),
        author: "visormatt".to_owned(),
        category: "spike".to_owned(),
        project_id,
        ..NewPlan::default()
    };
    Ok(client.plan_create(new).await?.id)
}

fn new_item(
    project_id: ProjectId,
    kind: ContextKind,
    title: &str,
    source: NewContextSource,
) -> NewContextItem {
    NewContextItem {
        owner: project_id.into(),
        kind,
        title: title.to_owned(),
        source,
        feeds_plans: true,
    }
}

fn authored(body: &str) -> NewContextSource {
    NewContextSource::Authored {
        body: body.to_owned(),
    }
}

async fn spec(client: &Client, project_id: ProjectId, title: &str) -> anyhow::Result<ContextItem> {
    let item = new_item(project_id, ContextKind::Spec, title, authored("# Body"));
    Ok(client.project_context_create(item, None).await?)
}

/// The conflict an error response carries.
fn conflict<T: std::fmt::Debug>(result: Result<T, ClientError>) -> anyhow::Result<Conflict> {
    match result {
        Err(ClientError::Call(err)) => {
            let conflict = Conflict::from_error(&err)
                .ok_or_else(|| anyhow::anyhow!("no conflict in {err:?}"))?;
            assert_eq!(err.code(), conflict.code());
            Ok(conflict)
        }
        other => anyhow::bail!("expected a conflict, got {other:?}"),
    }
}

/// Whether the call failed with `code` and a message that contains `text`.
fn refused<T>(result: Result<T, ClientError>, code: i32, text: &str) -> bool {
    matches!(result, Err(ClientError::Call(e)) if e.code() == code && e.message().contains(text))
}

fn titles(items: &[ContextItemSummary]) -> Vec<&str> {
    items.iter().map(|item| item.title.as_str()).collect()
}

/// Who made an item comes from the connection (plan 01a26736): an agent's tool server makes it
/// the agent's, with the plan it names when that plan exists, and the user's client makes it the
/// user's whatever it sends.
#[tokio::test]
async fn the_creator_is_the_caller_not_an_argument() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let agent = ot_client::connect_unix_as_agent(&otd.socket, None).await?;
    let p = project(&client, "Apex").await?;
    let plan_id = plan(&client, Some(p)).await?;
    let item = |title: &str| new_item(p, ContextKind::Spec, title, authored("b"));

    let work = AgentWork {
        plan_id: Some(plan_id),
        chat_id: Some(ChatId::new_v7()),
    };
    let mine = client
        .project_context_create(item("Mine"), Some(work))
        .await?;
    assert_eq!(mine.created_by, ContextCreator::User);

    let theirs = agent
        .project_context_create(item("Theirs"), Some(work))
        .await?;
    let expected = ContextCreator::Agent {
        plan_id: Some(plan_id),
        // No such chat, so it is not recorded.
        chat_id: None,
    };
    assert_eq!(theirs.created_by, expected);
    let unknown = agent.project_context_create(item("Unknown"), None).await?;
    assert_eq!(
        unknown.created_by,
        ContextCreator::Agent {
            plan_id: None,
            chat_id: None
        }
    );

    // It is kept, and the list carries it.
    let got = client.project_context_get(theirs.id).await?;
    assert_eq!(got.map(|i| i.created_by), Some(expected));
    let listed = client.project_context_list(p).await?;
    let by: Vec<_> = listed
        .iter()
        .map(|i| (i.title.as_str(), i.created_by))
        .collect();
    assert_eq!(
        by,
        [
            ("Mine", ContextCreator::User),
            ("Theirs", expected),
            ("Unknown", unknown.created_by)
        ]
    );
    Ok(())
}

#[tokio::test]
async fn items_are_created_read_edited_reordered_and_deleted() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let p = project(&client, "Apex").await?;
    assert_eq!(client.project_context_list(p).await?, []);

    let first = spec(&client, p, "First").await?;
    let web = client
        .project_context_create(
            new_item(
                p,
                ContextKind::Design,
                "Web",
                NewContextSource::Url {
                    // Nothing answers there, so it is added without a snapshot.
                    url: "http://127.0.0.1:1/a".to_owned(),
                },
            ),
            None,
        )
        .await?;
    let checkout = client
        .checkout_register(NewCheckout {
            repository_id: repository(&client, "app").await?,
            kind: CheckoutKind::Primary,
            path: dir.path().display().to_string(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    let chat = client
        .chat_create(None, None, None, None, None, Some(vec![checkout.id]), None)
        .await?;
    let thread = client
        .project_context_create(
            new_item(
                p,
                ContextKind::Thread,
                "Talk",
                NewContextSource::Thread { chat_id: chat.id },
            ),
            None,
        )
        .await?;

    // Reading one gives its text; the list gives only its size.
    assert_eq!(
        client.project_context_get(first.id).await?,
        Some(first.clone())
    );
    assert_eq!(
        first.source,
        ContextSource::Authored {
            body: "# Body".to_owned(),
            has_image: false
        }
    );
    let listed = client.project_context_list(p).await?;
    assert_eq!(titles(&listed), ["First", "Web", "Talk"]);
    assert_eq!(listed[0], first.clone().into());
    assert_eq!(
        listed[0].source,
        ContextSourceSummary::Authored {
            body_bytes: 6,
            has_image: false
        }
    );

    let edited = client
        .project_context_update(
            first.id,
            ContextItemPatch {
                title: Some("Renamed".to_owned()),
                feeds_plans: Some(false),
                body: Patch::Set("new".to_owned()),
                ..ContextItemPatch::default()
            },
        )
        .await?;
    assert_eq!(edited.title, "Renamed");
    assert!(!edited.feeds_plans);

    let reordered = client
        .project_context_reorder(p, vec![thread.id, first.id, web.id])
        .await?;
    assert_eq!(titles(&reordered), ["Talk", "Renamed", "Web"]);
    assert_eq!(client.project_context_list(p).await?, reordered);
    assert!(refused(
        client.project_context_reorder(p, vec![thread.id]).await,
        codes::INVALID,
        "order"
    ));

    client.project_context_delete(first.id).await?;
    assert_eq!(client.project_context_get(first.id).await?, None);
    assert_eq!(
        titles(&client.project_context_list(p).await?),
        ["Talk", "Web"]
    );
    Ok(())
}

#[tokio::test]
async fn a_list_of_the_largest_items_fits_in_a_message() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let p = project(&client, "Apex").await?;
    // JSON escapes each of these as six bytes, so a dozen would not fit with their text.
    let body = "\u{1}".repeat(CONTEXT_TEXT_MAX_BYTES);
    for n in 0..12 {
        let item = new_item(p, ContextKind::Spec, &format!("s{n}"), authored(&body));
        client.project_context_create(item, None).await?;
    }
    assert_eq!(client.project_context_list(p).await?.len(), 12);
    let plan_id = plan(&client, Some(p)).await?;
    assert_eq!(
        client.plan_context_effective(plan_id).await?.items.len(),
        12
    );
    Ok(())
}

#[tokio::test]
async fn a_repo_file_needs_a_repository_of_the_project() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let p = project(&client, "Apex").await?;
    let linked = repository(&client, "linked").await?;
    let other = repository(&client, "other").await?;
    client.project_link_repository(p, linked).await?;
    let file = |repository_id| {
        new_item(
            p,
            ContextKind::Spec,
            "File",
            NewContextSource::RepoFile {
                repository_id,
                path: "docs/spec.md".to_owned(),
            },
        )
    };

    let wrong = Conflict::RepositoryNotInProject {
        project_id: p,
        repository_id: other,
    };
    assert_eq!(
        conflict(client.project_context_create(file(other), None).await)?,
        wrong
    );
    assert_eq!(client.project_context_list(p).await?, []);

    let item = client.project_context_create(file(linked), None).await?;
    let to_other = ContextItemPatch {
        repository_id: Some(other),
        ..ContextItemPatch::default()
    };
    assert_eq!(
        conflict(
            client
                .project_context_update(item.id, to_other.clone())
                .await
        )?,
        wrong
    );
    client.project_link_repository(p, other).await?;
    let moved = client
        .project_context_update(item.id, to_other.clone())
        .await?;
    assert_eq!(
        moved.source,
        ContextSource::RepoFile {
            repository_id: Some(other),
            path: "docs/spec.md".to_owned()
        }
    );

    // On an item of another source the field itself is the mistake.
    let authored = spec(&client, p, "Spec").await?;
    assert!(refused(
        client.project_context_update(authored.id, to_other).await,
        codes::INVALID,
        "repositoryId:"
    ));
    Ok(())
}

#[tokio::test]
async fn an_error_names_what_is_wrong() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let p = project(&client, "Apex").await?;
    let item = spec(&client, p, "Spec").await?;
    let huge = "x".repeat(CONTEXT_TEXT_MAX_BYTES + 1);

    for (kind, title, source, field) in [
        (ContextKind::Spec, "t", authored(&huge), "body:"),
        (ContextKind::Spec, " ", authored(""), "title:"),
        (ContextKind::Thread, "t", authored(""), "source:"),
        (
            ContextKind::Spec,
            "t",
            NewContextSource::Url {
                url: "file:///etc/passwd".to_owned(),
            },
            "url:",
        ),
    ] {
        let result = client
            .project_context_create(new_item(p, kind, title, source), None)
            .await;
        assert!(refused(result, codes::INVALID, field), "{field}");
    }
    let patch = ContextItemPatch {
        body: Patch::Set(huge),
        ..ContextItemPatch::default()
    };
    assert!(refused(
        client.project_context_update(item.id, patch).await,
        codes::INVALID,
        "body:"
    ));

    let no_chat = new_item(
        p,
        ContextKind::Thread,
        "t",
        NewContextSource::Thread {
            chat_id: ChatId::new_v7(),
        },
    );
    assert!(refused(
        client.project_context_create(no_chat, None).await,
        codes::NOT_FOUND,
        "chat"
    ));
    let nowhere = ProjectId::new_v7();
    assert!(refused(
        client.project_context_list(nowhere).await,
        codes::NOT_FOUND,
        "project"
    ));
    assert!(refused(
        client
            .project_context_create(
                new_item(nowhere, ContextKind::Spec, "t", authored("")),
                None
            )
            .await,
        codes::NOT_FOUND,
        "project"
    ));

    let unknown = ContextItemId::new_v7();
    let plan_id = plan(&client, Some(p)).await?;
    let missing = [
        client
            .project_context_update(unknown, ContextItemPatch::default())
            .await
            .map(drop),
        client.project_context_delete(unknown).await,
        client
            .project_context_set_image(unknown, Base64Bytes(PNG.to_vec()))
            .await
            .map(drop),
        client.project_context_clear_image(unknown).await.map(drop),
        client.project_context_image(unknown).await.map(drop),
        client.project_context_refresh(unknown).await.map(drop),
        client
            .project_context_cancel_refresh(unknown)
            .await
            .map(drop),
        client
            .plan_context_set_override(plan_id, unknown, ContextOverrideMode::Include)
            .await
            .map(drop),
        client
            .plan_context_clear_override(plan_id, unknown)
            .await
            .map(drop),
    ];
    for (n, result) in missing.into_iter().enumerate() {
        assert!(
            refused(result, codes::NOT_FOUND, "context item"),
            "call {n}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_design_has_an_image() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let p = project(&client, "Apex").await?;
    let design = client
        .project_context_create(new_item(p, ContextKind::Design, "Look", authored("")), None)
        .await?;
    assert_eq!(client.project_context_image(design.id).await?, None);

    let mut bytes = PNG.to_vec();
    bytes.resize(CONTEXT_IMAGE_MAX_BYTES, 7);
    let set = client
        .project_context_set_image(design.id, Base64Bytes(bytes.clone()))
        .await?;
    assert!(matches!(
        set.source,
        ContextSource::Authored {
            has_image: true,
            ..
        }
    ));
    let image = client
        .project_context_image(design.id)
        .await?
        .ok_or_else(|| anyhow::anyhow!("no image"))?;
    assert_eq!(image.mime, AvatarMime::Png);
    assert!(image.data.0 == bytes);

    bytes.push(0);
    for (id, bad) in [
        (design.id, bytes),
        (design.id, b"GIF89a".to_vec()),
        (spec(&client, p, "Spec").await?.id, PNG.to_vec()),
    ] {
        assert!(refused(
            client.project_context_set_image(id, Base64Bytes(bad)).await,
            codes::INVALID,
            "image:"
        ));
    }

    let cleared = client.project_context_clear_image(design.id).await?;
    assert!(matches!(
        cleared.source,
        ContextSource::Authored {
            has_image: false,
            ..
        }
    ));
    assert_eq!(client.project_context_image(design.id).await?, None);
    Ok(())
}

/// Answer one request per entry, each with that status, content type and body; returns the URL.
async fn serve(
    answers: Vec<(u16, &'static str, String)>,
) -> anyhow::Result<(String, tokio::task::JoinHandle<std::io::Result<()>>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/page", listener.local_addr()?);
    let served = tokio::spawn(async move {
        for (status, mime, body) in answers {
            let (mut stream, _) = listener.accept().await?;
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(stream.read_u8().await?);
            }
            let head = format!(
                "HTTP/1.1 {status} X\r\ncontent-type: {mime}\r\ncontent-length: {}\r\n\
                 connection: close\r\n\r\n",
                body.len()
            );
            stream.write_all(head.as_bytes()).await?;
            // A refused answer is hung up on before its end.
            let _ = stream.write_all(body.as_bytes()).await;
        }
        Ok(())
    });
    Ok((url, served))
}

/// A URL item's snapshot and when it was fetched.
fn snapshot(item: &ContextItem) -> Option<(&str, i64)> {
    match &item.source {
        ContextSource::Url {
            snapshot: Some(text),
            fetched_at: Some(at),
            ..
        } => Some((text.trim(), at.0)),
        _ => None,
    }
}

#[tokio::test]
async fn a_url_is_snapshotted_and_a_failed_refresh_keeps_it() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let p = project(&client, "Apex").await?;
    let (url, served) = serve(vec![
        (200, "text/html; charset=utf-8", "<p>One</p>".to_owned()),
        (200, "text/markdown", "Two".to_owned()),
        (503, "text/plain", "down".to_owned()),
        (200, "application/pdf", "%PDF".to_owned()),
        (200, "text/plain", "x".repeat(5 * 1024 * 1024)),
        (200, "text/plain", "Three".to_owned()),
    ])
    .await?;

    let source = NewContextSource::Url { url: url.clone() };
    let item = client
        .project_context_create(new_item(p, ContextKind::Spec, "Web", source), None)
        .await?;
    let first = snapshot(&item);
    assert_eq!(first.map(|(text, _)| text), Some("One"));

    let refreshed = client.project_context_refresh(item.id).await?;
    let second = snapshot(&refreshed);
    assert_eq!(second.map(|(text, _)| text), Some("Two"));
    assert!(second.map(|(_, at)| at) >= first.map(|(_, at)| at));

    for why in ["503", "application/pdf", "larger than 4 MB"] {
        let failed = conflict(client.project_context_refresh(item.id).await)?;
        let Conflict::ContextRefreshFailed { item_id, message } = failed else {
            anyhow::bail!("{failed:?}");
        };
        assert_eq!(item_id, item.id);
        assert!(message.contains(why), "{message}");
        // The snapshot stays, and the item says why the last fetch failed.
        let kept = client
            .project_context_get(item.id)
            .await?
            .ok_or_else(|| anyhow::anyhow!("gone"))?;
        assert_eq!(snapshot(&kept), second);
        assert_eq!(fetch_error(&kept), Some(message.as_str()));
        assert_eq!(kept.updated_at, refreshed.updated_at);
    }

    // Another address is another page, so it is fetched as on create.
    let patch = ContextItemPatch {
        url: Some(format!("{url}/moved")),
        ..ContextItemPatch::default()
    };
    let moved = client.project_context_update(item.id, patch).await?;
    assert_eq!(snapshot(&moved).map(|(text, _)| text), Some("Three"));
    assert_eq!(fetch_error(&moved), None);
    served.await??;

    // Nothing answers any more: the item is added all the same, and a refresh says why not.
    let source = NewContextSource::Url { url };
    let offline = client
        .project_context_create(new_item(p, ContextKind::Spec, "Offline", source), None)
        .await?;
    assert_eq!(snapshot(&offline), None);
    assert!(fetch_error(&offline).is_some(), "{offline:?}");
    let result = client.project_context_refresh(offline.id).await;
    assert!(is_code(&result, codes::CONTEXT_REFRESH_FAILED));
    Ok(())
}

/// Why a URL item's last fetch failed.
fn fetch_error(item: &ContextItem) -> Option<&str> {
    match &item.source {
        ContextSource::Url { fetch_error, .. } => fetch_error.as_deref(),
        _ => None,
    }
}

#[tokio::test]
async fn a_failed_first_fetch_shows_on_the_item_until_one_succeeds() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let p = project(&client, "Apex").await?;
    let (url, served) = serve(vec![
        (503, "text/plain", "down".to_owned()),
        (200, "text/plain", "Up".to_owned()),
    ])
    .await?;

    // The item is saved all the same, and says why it has no snapshot, in the list too.
    let source = NewContextSource::Url { url };
    let item = client
        .project_context_create(new_item(p, ContextKind::Spec, "Web", source), None)
        .await?;
    assert_eq!(snapshot(&item), None);
    let why = fetch_error(&item).unwrap_or_default();
    assert!(why.contains("503"), "{item:?}");
    let listed = client.project_context_list(p).await?;
    let summary = listed.iter().find(|i| i.id == item.id).map(|i| &i.source);
    let Some(ContextSourceSummary::Url {
        fetch_error: listed_why,
        ..
    }) = summary
    else {
        anyhow::bail!("{summary:?}");
    };
    assert_eq!(listed_why.as_deref(), Some(why));

    // A fetch that works clears it.
    let refreshed = client.project_context_refresh(item.id).await?;
    assert_eq!(snapshot(&refreshed).map(|(text, _)| text), Some("Up"));
    assert_eq!(fetch_error(&refreshed), None);
    served.await??;
    Ok(())
}

#[tokio::test]
async fn refresh_is_refused_for_a_source_with_nothing_to_refresh() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let p = project(&client, "Apex").await?;
    let item = spec(&client, p, "Spec").await?;
    let result = client.project_context_refresh(item.id).await;
    assert!(is_code(&result, codes::CONTEXT_REFRESH_UNSUPPORTED));
    assert_eq!(
        conflict(result)?,
        Conflict::ContextRefreshUnsupported {
            item_id: item.id,
            source_kind: ContextSourceKind::Authored
        }
    );
    Ok(())
}

#[tokio::test]
async fn a_plan_overrides_its_projects_context() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let p = project(&client, "Apex").await?;
    let on = spec(&client, p, "On").await?;
    let off = client
        .project_context_create(
            NewContextItem {
                feeds_plans: false,
                ..new_item(p, ContextKind::Spec, "Off", authored(""))
            },
            None,
        )
        .await?;
    let plan_id = plan(&client, Some(p)).await?;

    let default = client.plan_context_effective(plan_id).await?;
    assert_eq!(titles(&default.items), ["On"]);
    assert_eq!(default.overrides, []);

    let pinned = client
        .plan_context_set_override(plan_id, off.id, ContextOverrideMode::Include)
        .await?;
    assert_eq!(titles(&pinned.items), ["On", "Off"]);
    let both = client
        .plan_context_set_override(plan_id, on.id, ContextOverrideMode::Exclude)
        .await?;
    assert_eq!(titles(&both.items), ["Off"]);
    assert_eq!(
        both.overrides,
        [
            PlanContextOverride {
                item_id: on.id,
                mode: ContextOverrideMode::Exclude
            },
            PlanContextOverride {
                item_id: off.id,
                mode: ContextOverrideMode::Include
            },
        ]
    );
    assert_eq!(client.plan_context_effective(plan_id).await?, both);

    client.plan_context_clear_override(plan_id, on.id).await?;
    let cleared = client.plan_context_clear_override(plan_id, off.id).await?;
    assert_eq!(cleared, default);
    // Nothing to clear changes nothing.
    assert_eq!(
        client.plan_context_clear_override(plan_id, off.id).await?,
        default
    );

    let elsewhere = spec(&client, project(&client, "Other").await?, "Theirs").await?;
    assert!(refused(
        client
            .plan_context_set_override(plan_id, elsewhere.id, ContextOverrideMode::Include)
            .await,
        codes::INVALID,
        "itemId:"
    ));
    let loose = plan(&client, None).await?;
    assert_eq!(
        client.plan_context_effective(loose).await?,
        PlanContext::default()
    );
    assert!(refused(
        client.plan_context_effective(PlanId::new_v7()).await,
        codes::NOT_FOUND,
        "plan"
    ));
    Ok(())
}

/// A plan's own visual goes through `project.context.create`, reaches only its plan (also one with
/// no project), is listed with its owner, and is promoted to the project by `plan.context.promote`.
#[tokio::test]
async fn a_visual_is_a_plans_own_context_until_it_is_promoted() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let p = project(&client, "Apex").await?;
    let (plan_id, other, loose) = (
        plan(&client, Some(p)).await?,
        plan(&client, Some(p)).await?,
        plan(&client, None).await?,
    );
    let visual = |owner: ContextOwner, title: &str, visual_id: &str| NewContextItem {
        owner,
        kind: ContextKind::Design,
        title: title.to_owned(),
        source: NewContextSource::Visual {
            visual_id: visual_id.to_owned(),
        },
        feeds_plans: true,
    };
    let id = client
        .visual_record("<html><title>Tabs</title><body>Boards</body></html>".to_owned())
        .await?
        .id;

    let missing = "f".repeat(64);
    assert!(refused(
        client
            .project_context_create(visual(plan_id.into(), "x", &missing), None)
            .await,
        codes::NOT_FOUND,
        "visual"
    ));
    assert!(refused(
        client
            .project_context_create(visual(plan_id.into(), "x", "nope"), None)
            .await,
        codes::INVALID,
        "visualId"
    ));
    let spec_visual = NewContextItem {
        kind: ContextKind::Spec,
        ..visual(plan_id.into(), "x", &id)
    };
    assert!(refused(
        client.project_context_create(spec_visual, None).await,
        codes::INVALID,
        "source"
    ));

    let mine = client
        .project_context_create(visual(plan_id.into(), "", &id), None)
        .await?;
    assert_eq!(mine.title, "Tabs");
    assert_eq!(mine.owner, ContextOwner::Plan { plan_id });
    assert!(!mine.feeds_plans);
    assert_eq!(
        mine.source,
        ContextSource::Visual {
            visual_id: id.clone()
        }
    );
    assert_eq!(
        client.project_context_get(mine.id).await?,
        Some(mine.clone())
    );
    let alone = client
        .project_context_create(visual(loose.into(), "Alone", &id), None)
        .await?;

    let own = client.plan_context_effective(plan_id).await?;
    assert_eq!(titles(&own.items), ["Tabs"]);
    assert_eq!(
        own.items[0].source,
        ContextSourceSummary::Visual {
            visual_id: id.clone()
        }
    );
    assert_eq!(own.items[0].owner, ContextOwner::Plan { plan_id });
    assert_eq!(
        titles(&client.plan_context_effective(loose).await?.items),
        ["Alone"]
    );
    assert!(client.plan_context_effective(other).await?.items.is_empty());
    assert!(client.project_context_list(p).await?.is_empty());
    assert!(refused(
        client
            .plan_context_set_override(other, mine.id, ContextOverrideMode::Include)
            .await,
        codes::INVALID,
        "itemId:"
    ));

    assert!(refused(
        client.plan_context_promote(loose, alone.id).await,
        codes::INVALID,
        "planId:"
    ));
    let promoted = client.plan_context_promote(plan_id, mine.id).await?;
    assert_eq!(titles(&promoted.items), ["Tabs"]);
    assert_eq!(
        promoted.overrides,
        [PlanContextOverride {
            item_id: mine.id,
            mode: ContextOverrideMode::Include
        }]
    );
    assert_eq!(
        promoted.items[0].owner,
        ContextOwner::Project { project_id: p }
    );
    assert_eq!(titles(&client.project_context_list(p).await?), ["Tabs"]);
    assert!(client.plan_context_effective(other).await?.items.is_empty());
    Ok(())
}
