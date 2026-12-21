//! `attachment.read` (plan 01a29437): a large file comes back in pieces, byte for byte.

use ot_api::domain::{ATTACHMENT_CHUNK_BYTES, SettingKey, SettingsScope};
use ot_api::{Base64Bytes, OtApiServer as _};
use ot_service::{Config, Service};

#[tokio::test]
async fn a_file_is_read_back_in_pieces() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let config = Config {
        model_dir: dir.path().join("no-model"),
        ..Config::default()
    };
    let service = Service::open(&dir.path().join("otd.db"), config).await?;
    let location = dir.path().join("attachments").display().to_string();
    service
        .store()
        .set_setting(
            SettingsScope::Global,
            SettingKey::AttachmentsLocation,
            &serde_json::json!(location),
        )
        .await?;
    let bytes: Vec<u8> = (0..ATTACHMENT_CHUNK_BYTES + 5)
        .map(|n| (n % 251) as u8)
        .collect();
    let uploaded = service
        .attachment_upload("a.bin".to_owned(), Base64Bytes(bytes.clone()))
        .await?;

    let first = service.attachment_read(uploaded.id, 0).await?;
    assert_eq!(first.data.0.len(), ATTACHMENT_CHUNK_BYTES);
    assert_eq!(first.attachment.byte_size, bytes.len() as u64);
    let rest = service
        .attachment_read(uploaded.id, ATTACHMENT_CHUNK_BYTES as u64)
        .await?;
    assert_eq!([first.data.0, rest.data.0].concat(), bytes);
    let past = service
        .attachment_read(uploaded.id, bytes.len() as u64)
        .await?;
    assert!(past.data.0.is_empty());
    Ok(())
}
