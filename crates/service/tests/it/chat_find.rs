//! `chat.find` over a stored thread longer than one turns page (plan 01a29e9f).

use jsonrpsee::RpcModule;
use ot_api::domain::{Chat, CheckoutKind, NewCheckout, NewRepository};
use ot_api::{CHAT_TURNS_DEFAULT, ChatFindResult, OtApiServer as _};
use ot_service::{Config, Service};
use serde_json::{Value, json};

use crate::chat_prompt_length::params;

#[tokio::test]
async fn find_counts_matches_per_turn_across_pages() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let config = Config {
        model_dir: dir.path().join("no-model"),
        ..Config::default()
    };
    let service = Service::open(&dir.path().join("otd.db"), config).await?;
    let module: RpcModule<Service> = service.clone().into_rpc();
    let store = service.store();
    let repository = store
        .register_repository(NewRepository {
            id: None,
            name: "r".to_owned(),
            remote_url: None,
            default_branch: None,
        })
        .await?;
    let checkout = store
        .register_checkout(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: dir.path().display().to_string(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    let chat: Chat = module
        .call(
            "chat.create",
            params(json!({"targets": [checkout.id], "driver": "codex"}))?,
        )
        .await?;
    // More turns than one page holds; "Needle" is in the prompt of turn 1 and the reply of
    // turn 2, twice in the tool output of the last, and "café" is in turn 3.
    let count = 2 * usize::try_from(CHAT_TURNS_DEFAULT)? + 5;
    let mut turn_ids = Vec::new();
    for n in 1..=count {
        let prompt = match n {
            1 => "Where is the Needle?".to_owned(),
            3 => "a café".to_owned(),
            _ => format!("turn {n}"),
        };
        let sent: Value = module
            .call(
                "chat.send",
                params(json!({"chatId": chat.id, "prompt": prompt}))?,
            )
            .await?;
        turn_ids.push(serde_json::from_value(sent["turn"]["id"].clone())?);
    }
    let reply = json!({"kind": "text", "text": "here is the needle"});
    store
        .append_chat_event(chat.id, Some(turn_ids[1]), "text", &reply)
        .await?;
    let call = json!({"kind": "toolCall", "id": "t1", "name": "Grep", "input": {"pattern": "x"}});
    let result =
        json!({"kind": "toolResult", "id": "t1", "output": "needle NEEDLE", "isError": false});
    let last = Some(turn_ids[count - 1]);
    store
        .append_chat_event(chat.id, last, "toolCall", &call)
        .await?;
    store
        .append_chat_event(chat.id, last, "toolResult", &result)
        .await?;

    let find = |query: &str| params(json!({"chatId": chat.id, "query": query}));
    let found: ChatFindResult = module.call("chat.find", find("needle")?).await?;
    let seqs: Vec<(i64, u32)> = found.turns.iter().map(|t| (t.seq, t.matches)).collect();
    let last_seq = i64::try_from(count)?;
    assert_eq!(seqs, vec![(1, 1), (2, 1), (last_seq, 2)]);
    assert_eq!(found.total, 4);

    let accent: ChatFindResult = module.call("chat.find", find("cafe")?).await?;
    assert_eq!(accent, ChatFindResult::default());
    let accented: ChatFindResult = module.call("chat.find", find("CAFÉ")?).await?;
    assert_eq!((accented.turns.len(), accented.total), (1, 1));
    let empty: ChatFindResult = module.call("chat.find", find("")?).await?;
    assert_eq!(empty, ChatFindResult::default());
    Ok(())
}
