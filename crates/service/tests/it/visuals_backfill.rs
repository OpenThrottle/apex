//! Visuals shown before every `show_visual` was kept (plan 01a27cfe): the startup backfill gives
//! them their row, once, and a (chat, tool call) finds the visual it showed.

use std::sync::Arc;

use ot_api::domain::{ChatAccess, ChatId, NewChat, visual_record_ref};
use ot_service::{Config, MemorySecretStore, SecretStore, Service};
use serde_json::{Value, json};

const TOOL: &str = "mcp__openthrottle__show_visual";

async fn call(
    service: &Service,
    chat: ChatId,
    id: &str,
    name: &str,
    input: Value,
    result: Option<(&str, bool)>,
) -> anyhow::Result<()> {
    let store = service.store();
    store
        .append_chat_event(
            chat,
            None,
            "toolCall",
            &json!({"id": id, "name": name, "input": input}),
        )
        .await?;
    if let Some((output, is_error)) = result {
        store
            .append_chat_event(
                chat,
                None,
                "toolResult",
                &json!({"id": id, "output": output, "isError": is_error}),
            )
            .await?;
    }
    Ok(())
}

#[tokio::test]
async fn backfill_keeps_unkept_visuals_once_and_the_lookup_finds_them() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let config = Config {
        model_dir: dir.path().join("no-model"),
        secrets: Some(Arc::new(MemorySecretStore::new()) as Arc<dyn SecretStore>),
        ..Config::default()
    };
    let service = Service::open(&dir.path().join("otd.db"), config).await?;
    let chat = service
        .store()
        .create_chat(NewChat {
            id: None,
            title: "t".to_owned(),
            title_set_by_user: false,
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: Vec::new(),
        })
        .await?
        .id;
    let chat_id = chat.to_string();
    let ok = Some(("Shown above your reply (9 bytes of HTML).", false));
    call(
        &service,
        chat,
        "old",
        TOOL,
        json!({"html": "<p>old</p>", "title": "Tabs"}),
        ok,
    )
    .await?;
    // Already kept: the result names it.
    let kept = "ab".repeat(32);
    let named = format!("Shown (kept as ot-visual:{kept}).");
    call(
        &service,
        chat,
        "kept",
        TOOL,
        json!({"html": "<p>kept</p>"}),
        Some((&named, false)),
    )
    .await?;
    // Not drawn: failed, never answered, invalid, another tool.
    call(
        &service,
        chat,
        "bad",
        TOOL,
        json!({"html": "<p>bad</p>"}),
        Some(("no", true)),
    )
    .await?;
    call(
        &service,
        chat,
        "open",
        TOOL,
        json!({"html": "<p>open</p>"}),
        None,
    )
    .await?;
    call(&service, chat, "blank", TOOL, json!({"html": " "}), ok).await?;
    call(
        &service,
        chat,
        "other",
        "Bash",
        json!({"html": "<p>x</p>"}),
        ok,
    )
    .await?;

    assert_eq!(service.visual_for_tool_call(&chat_id, "old").await?, None);
    assert_eq!(service.backfill_visuals().await?, 1);
    assert_eq!(service.backfill_visuals().await?, 0);

    let id = service
        .visual_for_tool_call(&chat_id, "old")
        .await?
        .expect("the backfilled visual has an id");
    assert_eq!(
        service.store().get_visual(&id).await?.as_deref(),
        Some("<p>old</p>")
    );
    // A result that names the visual wins; it need not be in the table.
    assert_eq!(
        service
            .visual_for_tool_call(&chat_id, "kept")
            .await?
            .as_deref(),
        visual_record_ref(&named)
    );
    for id in ["bad", "open", "blank", "other", "missing"] {
        assert_eq!(
            service.visual_for_tool_call(&chat_id, id).await?,
            None,
            "{id}"
        );
    }
    Ok(())
}
