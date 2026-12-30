//! `themes.*` (plan 01a2c5ba): the folder's themes, what a broken file does to one, publishing,
//! and the default's revisions.

use std::path::Path;
use std::time::Duration;

use jsonrpsee::RpcModule;
use jsonrpsee::core::params::ObjectParams;
use jsonrpsee::core::server::Subscription;
use ot_api::{PublishedTheme, PublishedThemeFile, PublishedThemes, ThemeDefault, ThemeImageChunk};
use ot_service::{Config, Service};
use serde_json::{Value, json};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nrest";
const JPEG: &[u8] = b"\xff\xd8\xff\xe0rest";

async fn open(dir: &Path) -> anyhow::Result<Service> {
    let config = Config {
        model_dir: dir.join("no-model"),
        ..Config::default()
    };
    Ok(Service::open(&dir.join("otd.db"), config).await?)
}

async fn module(dir: &Path) -> anyhow::Result<RpcModule<Service>> {
    Ok(ot_api::OtApiServer::into_rpc(open(dir).await?))
}

fn theme(name: &str, canvas: &str) -> String {
    json!({"name": name, "appearance": "dark", "canvas": canvas, "accent": "#FFAA00"}).to_string()
}

fn params(value: &Value) -> ObjectParams {
    let mut params = ObjectParams::new();
    for (key, value) in value.as_object().into_iter().flatten() {
        let _ = params.insert(key, value);
    }
    params
}

async fn call<T: serde::de::DeserializeOwned + Clone>(
    module: &RpcModule<Service>,
    method: &str,
    with: Value,
) -> anyhow::Result<T> {
    Ok(module.call(method, params(&with)).await?)
}

async fn list(module: &RpcModule<Service>) -> anyhow::Result<PublishedThemes> {
    call(module, "themes.list", json!({})).await
}

fn ids(themes: &PublishedThemes) -> Vec<&str> {
    themes.themes.iter().map(|theme| &*theme.id).collect()
}

/// The next items until one is as `wanted`.
async fn until(
    events: &mut Subscription,
    wanted: impl Fn(&PublishedThemes) -> bool,
) -> anyhow::Result<PublishedThemes> {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let (themes, _) = events
                .next::<PublishedThemes>()
                .await
                .ok_or_else(|| anyhow::anyhow!("the stream ended"))??;
            if wanted(&themes) {
                return Ok(themes);
            }
        }
    })
    .await?
}

#[tokio::test]
async fn a_saved_file_reaches_a_follower_and_a_broken_one_keeps_the_theme() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let service = open(dir.path()).await?;
    let folder = dir.path().join("themes");
    std::fs::create_dir_all(&folder)?;
    let file = folder.join("dusk.json");
    std::fs::write(&file, theme("Dusk", "#101820"))?;
    service.watch_themes();
    let module = ot_api::OtApiServer::into_rpc(service);
    let mut events = module
        .subscribe_unbounded("themes.subscribe", ObjectParams::new())
        .await?;
    let first = until(&mut events, |themes| ids(themes) == ["dusk"]).await?;
    anyhow::ensure!(first.problems.is_empty() && first.default.is_none());
    // The watcher starts in the background: nobody asks for the list again from here on.
    tokio::time::sleep(Duration::from_millis(500)).await;

    std::fs::write(&file, theme("Dusk", "#203040"))?;
    let edited = until(&mut events, |themes| {
        themes.themes[0].version != first.themes[0].version
    })
    .await?;
    let good: PublishedThemeFile = call(&module, "themes.read", json!({"id": "dusk"})).await?;
    anyhow::ensure!(good.json.contains("#203040"), "{}", good.json);

    // Half of it written, in place.
    let whole = theme("Dusk", "#405060");
    std::fs::write(&file, &whole[..whole.len() / 2])?;
    let broken = until(&mut events, |themes| !themes.problems.is_empty()).await?;
    anyhow::ensure!(broken.themes == edited.themes, "{broken:?}");
    anyhow::ensure!(broken.problems[0].file == "dusk.json");
    anyhow::ensure!(broken.problems[0].error.contains("JSON"), "{broken:?}");
    let still: PublishedThemeFile = call(&module, "themes.read", json!({"id": "dusk"})).await?;
    anyhow::ensure!(still == good);

    std::fs::write(&file, &whole)?;
    let mended = until(&mut events, |themes| themes.problems.is_empty()).await?;
    anyhow::ensure!(mended.themes[0].version != edited.themes[0].version);
    std::fs::remove_file(&file)?;
    until(&mut events, |themes| themes.themes.is_empty()).await?;
    Ok(())
}

#[tokio::test]
async fn publishing_replaces_the_theme_of_that_name_and_keeps_its_image() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let module = module(dir.path()).await?;
    let folder = dir.path().join("themes");
    let image = |bytes: &[u8]| ot_api::Base64Bytes(bytes.to_vec());
    let made: PublishedTheme = call(
        &module,
        "themes.publish",
        json!({"json": theme("Dusk", "#101820"), "image": image(PNG)}),
    )
    .await?;
    anyhow::ensure!((made.id.as_str(), made.light, made.dark) == ("dusk", false, true));
    anyhow::ensure!(made.image.as_ref().is_some_and(|i| i.file == "dusk.png"));

    let again: PublishedTheme = call(
        &module,
        "themes.publish",
        json!({"json": theme("dusk", "#203040")}),
    )
    .await?;
    anyhow::ensure!(again.id == "dusk" && again.version != made.version);
    anyhow::ensure!(again.image == made.image);
    // Another kind of image takes the old one's place.
    let _: PublishedTheme = call(
        &module,
        "themes.publish",
        json!({"json": theme("Dusk", "#203040"), "image": image(JPEG)}),
    )
    .await?;
    anyhow::ensure!(!folder.join("dusk.png").exists());
    let piece: ThemeImageChunk =
        call(&module, "themes.image", json!({"id": "dusk", "offset": 4})).await?;
    anyhow::ensure!(piece.data.0 == b"rest" && piece.image.size == 8);

    // Another name with the same id, a name given apart, and a built-in palette's.
    for (name, id) in [("Dusk!", "dusk-2"), ("Dracula", "dracula-theme")] {
        let other: PublishedTheme = call(
            &module,
            "themes.publish",
            json!({"name": name, "json": theme("Other", "#101820")}),
        )
        .await?;
        anyhow::ensure!((&*other.id, &*other.name) == (id, name), "{other:?}");
    }
    // Nothing half written is left.
    let mut files: Vec<String> = std::fs::read_dir(&folder)?
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .collect();
    files.sort();
    anyhow::ensure!(
        files == ["dracula-theme.json", "dusk-2.json", "dusk.jpg", "dusk.json"],
        "{files:?}"
    );

    for (bad, says) in [
        (json!({"json": "{"}), "JSON"),
        (
            json!({"json": theme("X", "#101820"), "name": " "}),
            "`name`",
        ),
        (
            json!({"json": theme("X", "#101820"), "image": image(b"text")}),
            "PNG",
        ),
        (
            json!({"json": r##"{"name":"X","appearance":"dark","canvas":"#101820","accent":"#FFAA00","css":"@import 'a';"}"##}),
            "`css`",
        ),
    ] {
        let refused = module
            .call::<_, PublishedTheme>("themes.publish", params(&bad))
            .await;
        let said = refused.expect_err("refused").to_string();
        anyhow::ensure!(said.contains(says), "{said}");
    }
    anyhow::ensure!(!folder.join("x.json").exists());

    let (): () = call(&module, "themes.remove", json!({"id": "dusk"})).await?;
    anyhow::ensure!(!folder.join("dusk.json").exists() && !folder.join("dusk.jpg").exists());
    anyhow::ensure!(ids(&list(&module).await?) == ["dracula-theme", "dusk-2"]);
    Ok(())
}

#[tokio::test]
async fn each_default_has_a_higher_revision_and_goes_with_its_theme() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let set = async |module: &RpcModule<Service>, id: &str| {
        call::<ThemeDefault>(module, "themes.setDefault", json!({"id": id})).await
    };
    let first = {
        let module = module(dir.path()).await?;
        anyhow::ensure!(set(&module, "dusk").await.is_err(), "there is none");
        let _: PublishedTheme = call(
            &module,
            "themes.publish",
            json!({"json": theme("Dusk", "#101820")}),
        )
        .await?;
        let first = set(&module, "dusk").await?;
        anyhow::ensure!(list(&module).await?.default.as_ref() == Some(&first));
        first
    };
    // After a restart, and after it was cleared: still higher.
    let module = module(dir.path()).await?;
    anyhow::ensure!(list(&module).await?.default == Some(first.clone()));
    let (): () = call(&module, "themes.clearDefault", json!({})).await?;
    anyhow::ensure!(list(&module).await?.default.is_none());
    let built_in = set(&module, "nord").await?;
    let again = set(&module, "dusk").await?;
    anyhow::ensure!(first.revision < built_in.revision && built_in.revision < again.revision);
    let (): () = call(&module, "themes.remove", json!({"id": "dusk"})).await?;
    anyhow::ensure!(list(&module).await?.default.is_none());
    Ok(())
}
