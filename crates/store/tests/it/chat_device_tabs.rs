//! A thread's device tabs (plan 01a2a1bd): one per device, kept across a restart, gone with the
//! thread.

use ot_api::domain::{ChatAccess, ChatId, CheckoutId, NewChat};
use ot_api::{HostDeviceKind, HostDeviceTab};
use ot_store::{Store, StoreError};

const IPHONE: &str = "ios:A";
const PIXEL: &str = "avd:Pixel_9";
const PHONE: &str = "adb:P";

async fn chat(store: &Store) -> anyhow::Result<ChatId> {
    let chat = store
        .create_chat(NewChat {
            id: None,
            title: "c".to_owned(),
            title_set_by_user: false,
            driver: "claude".to_owned(),
            model: None,
            effort: None,
            access: ChatAccess::Supervised,
            targets: vec![CheckoutId::new_v7()],
        })
        .await?;
    Ok(chat.id)
}

/// The tabs' devices, the selected one marked.
fn strip(tabs: &[HostDeviceTab]) -> Vec<String> {
    tabs.iter()
        .map(|tab| format!("{}{}", tab.device_id, if tab.selected { "*" } else { "" }))
        .collect()
}

#[tokio::test]
async fn tabs_open_once_per_device_and_survive_a_restart() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("otd.db");
    let store = Store::open(&path).await?;
    let (one, two) = (chat(&store).await?, chat(&store).await?);
    let open = |id: &'static str, kind| store.open_device_tab(one, id, "Device", kind, true);
    open(IPHONE, HostDeviceKind::IosSimulator).await?;
    open(PIXEL, HostDeviceKind::AndroidEmulator).await?;
    let tabs = open(PHONE, HostDeviceKind::AndroidPhysical).await?;
    assert_eq!(strip(&tabs), ["ios:A", "avd:Pixel_9", "adb:P*"]);
    // One that is open is selected, not opened again.
    let tabs = open(IPHONE, HostDeviceKind::IosSimulator).await?;
    assert_eq!(strip(&tabs), ["ios:A*", "avd:Pixel_9", "adb:P"]);
    store
        .open_device_tab(two, IPHONE, "Device", HostDeviceKind::IosSimulator, true)
        .await?;
    store.select_device_tab(one, PIXEL).await?;

    drop(store);
    let store = Store::open(&path).await?;
    let tabs = store.device_tabs(one).await?;
    assert_eq!(strip(&tabs), ["ios:A", "avd:Pixel_9*", "adb:P"]);
    assert_eq!(tabs[1].kind, HostDeviceKind::AndroidEmulator);

    // The next one is selected, else the one before.
    let tabs = store.close_device_tab(one, PIXEL).await?;
    assert_eq!(strip(&tabs), ["ios:A", "adb:P*"]);
    let tabs = store.close_device_tab(one, PHONE).await?;
    assert_eq!(strip(&tabs), ["ios:A*"]);
    assert_eq!(
        strip(&store.close_device_tab(one, PHONE).await?),
        ["ios:A*"]
    );
    assert!(matches!(
        store.select_device_tab(one, PHONE).await,
        Err(StoreError::NotFound(_))
    ));
    assert_eq!(strip(&store.device_tabs(two).await?), ["ios:A*"]);
    Ok(())
}

#[tokio::test]
async fn archiving_a_thread_closes_its_tabs() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let store = Store::open(&dir.path().join("otd.db")).await?;
    let id = chat(&store).await?;
    let open = || store.open_device_tab(id, IPHONE, "iPhone", HostDeviceKind::IosSimulator, true);
    open().await?;
    store.archive_chat(id).await?;
    assert!(store.device_tabs(id).await?.is_empty());
    assert!(matches!(open().await, Err(StoreError::NotFound(_))));
    assert!(store.device_tabs(ChatId::new_v7()).await.is_err());
    Ok(())
}
