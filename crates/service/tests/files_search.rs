//! `files.search` ranks across checkouts, sees files added after the first query, and refuses an
//! unknown checkout with `NOT_FOUND`.

use std::time::{Duration, Instant};

use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use ot_api::FileSearchResult;
use ot_api::OtApiServer as _;
use ot_api::domain::{CheckoutId, CheckoutKind, NewCheckout, NewRepository};
use ot_service::{Config, Service};
use serde_json::json;

fn params(value: serde_json::Value) -> anyhow::Result<ObjectParams> {
    let mut object = ObjectParams::new();
    if let serde_json::Value::Object(map) = value {
        for (name, value) in map {
            object.insert(&name, value)?;
        }
    }
    Ok(object)
}

async fn register(service: &Service, path: &std::path::Path) -> anyhow::Result<CheckoutId> {
    let repository = service
        .store()
        .register_repository(NewRepository {
            id: None,
            name: path.display().to_string(),
            remote_url: None,
            default_branch: None,
        })
        .await?;
    let checkout = service
        .store()
        .register_checkout(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: path.display().to_string(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    Ok(checkout.id)
}

async fn search(
    module: &RpcModule<Service>,
    ids: &[CheckoutId],
    query: &str,
) -> anyhow::Result<FileSearchResult> {
    Ok(module
        .call(
            "files.search",
            params(json!({"params": {"checkoutIds": ids, "query": query, "limit": 20}}))?,
        )
        .await?)
}

async fn open(dir: &std::path::Path) -> anyhow::Result<Service> {
    let mut config = Config {
        model_dir: dir.join("no-model"),
        ..Config::default()
    };
    config.file_index.wait = Duration::from_secs(10);
    config.file_index.debounce = Duration::from_millis(30);
    Ok(Service::open(&dir.join("otd.db"), config).await?)
}

#[tokio::test]
async fn files_search_ranks_across_checkouts_and_sees_new_files() -> anyhow::Result<()> {
    let data = tempfile::tempdir()?;
    let first = tempfile::tempdir()?;
    let second = tempfile::tempdir()?;
    std::fs::create_dir_all(first.path().join("src"))?;
    std::fs::write(first.path().join("src/parser.rs"), "x")?;
    std::fs::write(first.path().join("README.md"), "x")?;
    std::fs::write(second.path().join("parser.rs"), "x")?;
    std::fs::write(second.path().join("notes.txt"), "x")?;
    std::fs::write(second.path().join("p_a_r_s_e_r.txt"), "x")?;

    let service = open(data.path()).await?;
    let module: RpcModule<Service> = service.clone().into_rpc();
    let a = register(&service, first.path()).await?;
    let b = register(&service, second.path()).await?;

    let found = search(&module, &[a, b], "parser").await?;
    assert!(!found.indexing);
    let hits: Vec<(CheckoutId, &str)> = found
        .entries
        .iter()
        .map(|m| (m.checkout_id, m.path.as_str()))
        .collect();
    assert!(hits.contains(&(a, "src/parser.rs")), "{hits:?}");
    assert!(hits.contains(&(b, "parser.rs")), "{hits:?}");
    assert!(
        hits.iter()
            .all(|(_, path)| path.contains("parser") || path.contains("p_a_r"))
    );
    // The scattered match ranks below both exact ones, though it is in the first checkout's rival.
    assert_eq!(hits.last(), Some(&(b, "p_a_r_s_e_r.txt")), "{hits:?}");
    assert!(!found.entries[0].match_indices.is_empty());

    // A file added after the first query shows up once the watcher has seen it.
    std::fs::write(first.path().join("src/zebra_fresh.rs"), "x")?;
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let found = search(&module, &[a], "zebra_fresh").await?;
        if found.entries.iter().any(|m| m.path == "src/zebra_fresh.rs") {
            break;
        }
        assert!(Instant::now() < deadline, "the new file never appeared");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    // The working directory (first id) wins a tie.
    let tied = search(&module, &[b, a], "").await?;
    assert_eq!(tied.entries[0].checkout_id, b);
    let tied = search(&module, &[a, b], "").await?;
    assert_eq!(tied.entries[0].checkout_id, a);
    Ok(())
}

#[tokio::test]
async fn files_search_refuses_an_unknown_checkout() -> anyhow::Result<()> {
    let data = tempfile::tempdir()?;
    let folder = tempfile::tempdir()?;
    let service = open(data.path()).await?;
    let module: RpcModule<Service> = service.clone().into_rpc();
    let known = register(&service, folder.path()).await?;
    let err = search(&module, &[known, CheckoutId::new_v7()], "x")
        .await
        .err()
        .map(|err| err.to_string())
        .unwrap_or_default();
    assert!(
        err.to_lowercase().contains("not found") || err.contains("checkout"),
        "{err}"
    );
    Ok(())
}

#[tokio::test]
async fn files_search_skips_a_checkout_whose_folder_is_gone() -> anyhow::Result<()> {
    let data = tempfile::tempdir()?;
    let healthy = tempfile::tempdir()?;
    let doomed = tempfile::tempdir()?;
    std::fs::write(healthy.path().join("parser.rs"), "x")?;
    std::fs::write(doomed.path().join("parser.rs"), "x")?;
    let service = open(data.path()).await?;
    let module: RpcModule<Service> = service.clone().into_rpc();
    let a = register(&service, doomed.path()).await?;
    let b = register(&service, healthy.path()).await?;
    let doomed_path = doomed.path().to_owned();
    drop(doomed);
    assert!(!doomed_path.exists());

    let found = search(&module, &[a, b], "parser").await?;
    let hits: Vec<_> = found
        .entries
        .iter()
        .map(|m| (m.checkout_id, m.path.as_str()))
        .collect();
    assert_eq!(hits, vec![(b, "parser.rs")]);

    // With nothing usable left, the call is NOT_FOUND.
    let err = search(&module, &[a], "parser")
        .await
        .err()
        .map(|e| e.to_string());
    assert!(err.is_some_and(|e| e.to_lowercase().contains("not found") || e.contains("folder")));
    Ok(())
}
