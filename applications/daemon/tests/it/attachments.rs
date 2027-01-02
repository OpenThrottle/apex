//! Chat image attachments (plan b8f7f54e) through a real `otd`: `attachment.upload`, its
//! rejections, `attachment.get` and the cleanup pass of unsent images.

use std::path::Path;
use std::time::Duration;

use crate::common::{Daemon, PATIENCE, Timing, is_code};
use ot_client::domain::{
    ATTACHMENT_CHUNK_BYTES, Attachment, AttachmentMime, MAX_ATTACHMENT_BYTES,
    MAX_INLINE_ATTACHMENT_BYTES, SettingKey, SettingsScope,
};
use ot_client::{Base64Bytes, ClientError, Conflict, OtApiClient, codes};
use serde_json::json;

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

const PNG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

fn png(len: usize) -> Vec<u8> {
    let mut bytes = PNG.to_vec();
    bytes.resize(len.max(PNG.len()), 7);
    bytes
}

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

/// The files in `folder`, by name.
fn files(folder: &Path) -> anyhow::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(folder)? {
        names.push(entry?.file_name().to_string_lossy().into_owned());
    }
    names.sort();
    Ok(names)
}

#[tokio::test]
async fn an_upload_is_stored_under_home_and_read_back() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home)?;
    let otd =
        Daemon::start_with_env(dir.path(), FAST, &[], &[(ot_platform::HOME_VAR, &home)]).await?;
    let client = otd.unix().await?;

    // The name says GIF and carries a path; the bytes are a PNG, and they win.
    let bytes = png(64);
    let attachment = client
        .attachment_upload(
            "/Users/someone/Desktop/shot.gif".to_owned(),
            Base64Bytes(bytes.clone()),
        )
        .await?;
    assert_eq!(attachment.mime, AttachmentMime::Png);
    assert_eq!(attachment.byte_size, 64);
    assert_eq!(attachment.file_name, "shot.gif");
    assert_eq!(attachment.turn_id, None);

    let folder = home.join(".openthrottle/attachments");
    assert_eq!(files(&folder)?, [format!("{}.png", attachment.id)]);
    #[cfg(unix)]
    {
        let file = folder.join(format!("{}.png", attachment.id));
        assert_eq!(
            ot_platform::files::mode(&std::fs::metadata(&file)?),
            cfg!(unix).then_some(0o600)
        );
        assert_eq!(
            ot_platform::files::mode(&std::fs::metadata(&folder)?),
            cfg!(unix).then_some(0o700)
        );
    }

    let read = client.attachment_get(attachment.id).await?;
    assert_eq!(read.attachment, attachment);
    assert_eq!(read.data.0, bytes);

    // On the wire the record is camelCase and the type is the MIME text.
    let wire = serde_json::to_value(&attachment)?;
    assert_eq!(wire["mime"], "image/png");
    assert_eq!(wire["byteSize"], 64);
    assert_eq!(wire["fileName"], "shot.gif");

    let unknown = ot_client::domain::AttachmentId::new_v7();
    assert!(is_code(
        &client.attachment_get(unknown).await,
        codes::NOT_FOUND
    ));
    Ok(())
}

#[tokio::test]
async fn the_largest_image_travels_over_a_phone_connection() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let local = otd.unix().await?;
    let folder = dir.path().join("attachments");
    local
        .settings_set(
            SettingsScope::Global,
            SettingKey::AttachmentsLocation,
            json!(folder.to_string_lossy()),
        )
        .await?;
    // A phone over TCP sends the bytes, never a path on the Mac.
    let phone = otd.tcp().await?;
    let bytes = png(MAX_INLINE_ATTACHMENT_BYTES);
    let attachment = phone
        .attachment_upload("big.png".to_owned(), Base64Bytes(bytes.clone()))
        .await?;
    assert_eq!(attachment.byte_size, MAX_INLINE_ATTACHMENT_BYTES as u64);
    assert_eq!(files(&folder)?, [format!("{}.png", attachment.id)]);
    let read = phone.attachment_get(attachment.id).await?;
    assert_eq!(read.data.0.len(), MAX_INLINE_ATTACHMENT_BYTES);
    assert!(read.data.0 == bytes);
    Ok(())
}

#[tokio::test]
async fn the_type_comes_from_the_bytes_and_one_message_is_bounded() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let folder = dir.path().join("attachments");
    client
        .settings_set(
            SettingsScope::Global,
            SettingKey::AttachmentsLocation,
            json!(folder.to_string_lossy()),
        )
        .await?;

    // Each accepted type, sniffed from its magic bytes.
    for (bytes, mime) in [
        (vec![0xff, 0xd8, 0xff, 0xe0, 0], AttachmentMime::Jpeg),
        (b"GIF89a\x01\x00".to_vec(), AttachmentMime::Gif),
        (
            b"RIFF\x04\x00\x00\x00WEBPVP8 ".to_vec(),
            AttachmentMime::Webp,
        ),
    ] {
        let attachment = client
            .attachment_upload("x.png".to_owned(), Base64Bytes(bytes))
            .await?;
        assert_eq!(attachment.mime, mime);
    }

    // Anything else, whatever its name says.
    for bytes in [
        b"%PDF-1.7\0\x01".to_vec(),
        b"<svg/>\xff\xfe".to_vec(),
        b"RIFF\0\0\0\0WAVE".to_vec(),
        b"PK\x03\x04".to_vec(),
    ] {
        let attachment = client
            .attachment_upload("x.png".to_owned(), Base64Bytes(bytes))
            .await?;
        assert_eq!(attachment.mime, AttachmentMime::File);
    }
    let len = MAX_INLINE_ATTACHMENT_BYTES + 1;
    assert_eq!(
        conflict(
            client
                .attachment_upload("x.png".to_owned(), Base64Bytes(png(len)))
                .await
        )?,
        Conflict::AttachmentTooLarge {
            len: len as u64,
            max: MAX_INLINE_ATTACHMENT_BYTES as u64
        }
    );
    assert!(is_code(
        &client
            .attachment_upload("x.png".to_owned(), Base64Bytes(Vec::new()))
            .await,
        codes::INVALID
    ));
    // A refused upload leaves no file behind: only the seven accepted ones are there.
    assert_eq!(files(&folder)?.len(), 7);
    Ok(())
}

#[tokio::test]
async fn a_text_file_is_stored_and_read_back() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.unix().await?;
    let folder = dir.path().join("attachments");
    client
        .settings_set(
            SettingsScope::Global,
            SettingKey::AttachmentsLocation,
            json!(folder.to_string_lossy()),
        )
        .await?;

    let body = "fn main() {}\n".as_bytes().to_vec();
    let attachment = client
        .attachment_upload("main.rs".to_owned(), Base64Bytes(body.clone()))
        .await?;
    assert_eq!(attachment.mime, AttachmentMime::Text);
    assert_eq!(attachment.file_name, "main.rs");
    let read = client.attachment_get(attachment.id).await?;
    assert!(read.data.0 == body);
    assert!(files(&folder)?.iter().any(|name| name.ends_with(".txt")));

    let unnamed = client
        .attachment_upload(String::new(), Base64Bytes(b"x".to_vec()))
        .await?;
    assert_eq!(unnamed.file_name, "file");

    // Longer than is inlined into a prompt, it is still text.
    let long = vec![b'a'; ot_client::domain::CONTEXT_TEXT_MAX_BYTES + 1];
    let long = client
        .attachment_upload("big.txt".to_owned(), Base64Bytes(long))
        .await?;
    assert_eq!(long.mime, AttachmentMime::Text);
    Ok(())
}

#[tokio::test]
async fn the_cleanup_pass_deletes_unsent_images() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    // Every image is old enough at once, and the pass runs every 100 ms.
    let otd = Daemon::start_with(
        dir.path(),
        FAST,
        &[
            "--attachment-sweep-every-ms",
            "100",
            "--attachment-max-age-ms",
            "0",
        ],
    )
    .await?;
    let client = otd.unix().await?;
    let folder = dir.path().join("attachments");
    client
        .settings_set(
            SettingsScope::Global,
            SettingKey::AttachmentsLocation,
            json!(folder.to_string_lossy()),
        )
        .await?;
    let attachment = client
        .attachment_upload("a.png".to_owned(), Base64Bytes(png(32)))
        .await?;

    let deadline = tokio::time::Instant::now() + PATIENCE;
    // The row goes first, then the file.
    while !is_code(
        &client.attachment_get(attachment.id).await,
        codes::NOT_FOUND,
    ) || !files(&folder)?.is_empty()
    {
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "the cleanup pass never deleted the unsent image and its file"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Ok(())
}

/// Upload `bytes` as a phone or the app does a large file.
async fn upload_in_chunks(
    client: &impl OtApiClient,
    name: &str,
    bytes: &[u8],
) -> anyhow::Result<Attachment> {
    let id = client
        .attachment_upload_begin(name.to_owned(), bytes.len() as u64)
        .await?;
    let mut offset = 0;
    for chunk in bytes.chunks(ATTACHMENT_CHUNK_BYTES) {
        client
            .attachment_upload_chunk(id, offset, Base64Bytes(chunk.to_vec()))
            .await?;
        offset += chunk.len() as u64;
    }
    let attachment = client.attachment_upload_finish(id).await?;
    assert_eq!(attachment.id, id);
    Ok(attachment)
}

#[tokio::test]
async fn a_large_file_uploads_in_chunks_and_can_be_cancelled() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start(dir.path(), FAST).await?;
    let client = otd.tcp().await?;
    let folder = dir.path().join("attachments");
    otd.unix()
        .await?
        .settings_set(
            SettingsScope::Global,
            SettingKey::AttachmentsLocation,
            json!(folder.to_string_lossy()),
        )
        .await?;

    let max = MAX_ATTACHMENT_BYTES as u64;
    assert_eq!(
        conflict(
            client
                .attachment_upload_begin("big.bin".to_owned(), max + 1)
                .await
        )?,
        Conflict::AttachmentTooLarge { len: max + 1, max }
    );
    assert!(is_code(
        &client.attachment_upload_begin("none".to_owned(), 0).await,
        codes::INVALID
    ));

    // Cancelled half way: nothing is left, and the upload is gone.
    let chunk = vec![0_u8; ATTACHMENT_CHUNK_BYTES];
    let id = client
        .attachment_upload_begin("big.bin".to_owned(), max)
        .await?;
    client
        .attachment_upload_chunk(id, 0, Base64Bytes(chunk.clone()))
        .await?;
    // Out of order, and unfinished.
    assert!(is_code(
        &client
            .attachment_upload_chunk(id, 0, Base64Bytes(chunk.clone()))
            .await,
        codes::INVALID
    ));
    assert!(is_code(
        &client.attachment_upload_finish(id).await,
        codes::INVALID
    ));
    client.attachment_upload_cancel(id).await?;
    assert!(files(&folder)?.is_empty());
    assert!(is_code(
        &client
            .attachment_upload_chunk(id, chunk.len() as u64, Base64Bytes(chunk))
            .await,
        codes::NOT_FOUND
    ));

    let bytes = vec![0_u8; MAX_ATTACHMENT_BYTES];
    let attachment = upload_in_chunks(&client, "big.bin", &bytes).await?;
    assert_eq!(attachment.mime, AttachmentMime::File);
    assert_eq!(attachment.byte_size, max);
    let stored = folder.join(format!("{}.bin", attachment.id));
    assert!(std::fs::read(stored)? == bytes);
    // Too large to read back in one message.
    assert_eq!(
        conflict(client.attachment_get(attachment.id).await)?,
        Conflict::AttachmentTooLarge {
            len: max,
            max: MAX_INLINE_ATTACHMENT_BYTES as u64
        }
    );
    Ok(())
}

/// The recorded stdout of a Claude replay, as the CLI printed it.
fn recorded_stdout(name: &str) -> anyhow::Result<String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/replays/claude")
        .join(format!("{name}.ndjson"));
    let mut out = String::new();
    for line in std::fs::read_to_string(path)?.lines() {
        let frame: serde_json::Value = serde_json::from_str(line)?;
        if frame["channel"] == "stdout"
            && let Some(data) = frame["data"].as_str()
        {
            out.push_str(data.trim_end());
            out.push('\n');
        }
    }
    Ok(out)
}

#[tokio::test]
async fn a_sent_image_reaches_claude_staged_and_is_kept_by_its_turn() -> anyhow::Result<()> {
    use ot_client::TurnSettings;
    use ot_client::domain::{CheckoutKind, NewCheckout, NewRepository, TurnStatus};

    let dir = tempfile::tempdir()?;
    let home = dir.path().join("home");
    let folder = home.join(".openthrottle/attachments");
    std::fs::create_dir_all(&home)?;
    std::fs::write(
        dir.path().join("plain.out"),
        recorded_stdout("simple-turn")?,
    )?;
    // The fake CLI logs its argv, the first stdin line (the prompt) and what the turn's staging
    // folder holds while it runs, then plays a recorded turn.
    let fake = dir.path().join("fake-claude");
    std::fs::write(
        &fake,
        format!(
            "#!/bin/sh\n{probe}printf '%s\\n' \"$*\" >> '{argv}'\nhead -n 1 >> '{stdin}'\nls '{folder}'/.turn-* >> '{staged}'\ncat '{plain}'\n",
            probe = crate::common::FAKE_CLI_PROBE,
            argv = dir.path().join("argv.log").display(),
            stdin = dir.path().join("stdin.log").display(),
            folder = folder.display(),
            staged = dir.path().join("staged.log").display(),
            plain = dir.path().join("plain.out").display(),
        ),
    )?;
    ot_platform::files::set_mode(&fake, 0o755)?;
    let otd = Daemon::start_with_env(
        dir.path(),
        FAST,
        &[],
        &[
            (ot_platform::HOME_VAR, &home),
            ("OT_CLAUDE_BIN", fake.as_path()),
        ],
    )
    .await?;
    let client = otd.unix().await?;
    let repository = client
        .repository_register(NewRepository {
            name: "app".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    let target = client
        .checkout_register(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: dir.path().display().to_string(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?
        .id;
    let settings = || {
        Some(TurnSettings {
            targets: Some(vec![target]),
            ..TurnSettings::default()
        })
    };
    let image = client
        .attachment_upload("shot.png".to_owned(), Base64Bytes(png(32)))
        .await?;

    // Too many, or one twice, is refused before anything is written.
    let many = vec![image.id; 101];
    let refused = client
        .chat_send(None, "look".to_owned(), None, settings(), Some(many))
        .await;
    assert!(is_code(&refused, codes::INVALID), "{refused:?}");
    let twice = client
        .chat_send(
            None,
            "look".to_owned(),
            None,
            settings(),
            Some(vec![image.id, image.id]),
        )
        .await;
    assert!(is_code(&twice, codes::INVALID), "{twice:?}");

    let sent = client
        .chat_send(
            None,
            "look".to_owned(),
            None,
            settings(),
            Some(vec![image.id]),
        )
        .await?;
    assert_eq!(sent.turn.attachments.len(), 1);
    assert_eq!(sent.turn.attachments[0].id, image.id);
    assert_eq!(sent.turn.attachments[0].turn_id, Some(sent.turn.id));
    assert_eq!(
        client.attachment_get(image.id).await?.attachment.turn_id,
        Some(sent.turn.id)
    );

    let deadline = tokio::time::Instant::now() + PATIENCE;
    let turn = loop {
        let turns = client.chat_turns(sent.chat.id, None, None).await?.turns;
        let turn = turns
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("no turn"))?
            .turn;
        if turn.status.is_settled() {
            break turn;
        }
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "the turn never ended"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(turn.status, TurnStatus::Completed, "{:?}", turn.outcome);
    // The turn replays with its image.
    assert_eq!(turn.attachments, sent.turn.attachments);

    // The CLI was granted the turn's own folder and told where the image is in it.
    let argv = std::fs::read_to_string(dir.path().join("argv.log"))?;
    let staged = std::fs::read_to_string(dir.path().join("staged.log"))?;
    let file = format!("{}.png", image.id);
    assert_eq!(staged.trim(), file, "{staged}");
    let stdin = std::fs::read_to_string(dir.path().join("stdin.log"))?;
    let line: serde_json::Value = serde_json::from_str(stdin.trim())?;
    let prompt = line["message"]["content"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("no prompt in {stdin}"))?;
    assert!(
        prompt.starts_with("The user attached these images"),
        "{prompt}"
    );
    assert!(prompt.ends_with("\n\nlook"), "{prompt}");
    let listed = prompt
        .lines()
        .find_map(|line| line.strip_prefix("- "))
        .ok_or_else(|| anyhow::anyhow!("no path in {prompt}"))?;
    let listed = Path::new(listed);
    assert_eq!(listed.file_name(), Some(std::ffi::OsStr::new(&file)));
    let staging = listed
        .parent()
        .ok_or_else(|| anyhow::anyhow!("no folder"))?;
    assert_eq!(staging.parent(), Some(folder.as_path()));
    assert!(
        argv.contains(&format!("--add-dir {}", staging.display())),
        "{argv}"
    );
    // The staging folder went with the run; the upload stays.
    assert!(!staging.exists());
    assert_eq!(files(&folder)?, [file]);

    // An image goes with one turn only.
    let again = client
        .chat_send(
            Some(sent.chat.id),
            "again".to_owned(),
            None,
            None,
            Some(vec![image.id]),
        )
        .await;
    assert!(is_code(&again, codes::INVALID), "{again:?}");
    Ok(())
}

#[tokio::test]
async fn a_pdf_and_a_zip_are_staged_for_the_turn_and_removed_after_it() -> anyhow::Result<()> {
    use ot_client::TurnSettings;
    use ot_client::domain::{CheckoutKind, NewCheckout, NewRepository, TurnStatus};

    let dir = tempfile::tempdir()?;
    let home = dir.path().join("home");
    let folder = home.join(".openthrottle/attachments");
    std::fs::create_dir_all(&home)?;
    std::fs::write(
        dir.path().join("plain.out"),
        recorded_stdout("simple-turn")?,
    )?;
    // While it runs, the fake CLI reads every staged file: they are there for the whole turn.
    let fake = dir.path().join("fake-claude");
    std::fs::write(
        &fake,
        format!(
            "#!/bin/sh\n{probe}printf '%s\\n' \"$*\" >> '{argv}'\nhead -n 1 >> '{stdin}'\ncat '{folder}'/.turn-*/*/* >> '{staged}'\ncat '{plain}'\n",
            probe = crate::common::FAKE_CLI_PROBE,
            argv = dir.path().join("argv.log").display(),
            stdin = dir.path().join("stdin.log").display(),
            folder = folder.display(),
            staged = dir.path().join("staged.log").display(),
            plain = dir.path().join("plain.out").display(),
        ),
    )?;
    ot_platform::files::set_mode(&fake, 0o755)?;
    let otd = Daemon::start_with_env(
        dir.path(),
        FAST,
        &[],
        &[
            (ot_platform::HOME_VAR, &home),
            ("OT_CLAUDE_BIN", fake.as_path()),
        ],
    )
    .await?;
    let client = otd.unix().await?;
    let repository = client
        .repository_register(NewRepository {
            name: "app".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    let target = client
        .checkout_register(NewCheckout {
            repository_id: repository.id,
            kind: CheckoutKind::Primary,
            path: dir.path().display().to_string(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?
        .id;
    let pdf = client
        .attachment_upload(
            "report.pdf".to_owned(),
            Base64Bytes(b"%PDF-1.7 one;".to_vec()),
        )
        .await?;
    let zip = client
        .attachment_upload(
            "../../x".to_owned(),
            Base64Bytes(b"PK\x03\x04two;".to_vec()),
        )
        .await?;
    let sent = client
        .chat_send(
            None,
            "look".to_owned(),
            None,
            Some(TurnSettings {
                targets: Some(vec![target]),
                ..TurnSettings::default()
            }),
            Some(vec![pdf.id, zip.id]),
        )
        .await?;

    let deadline = tokio::time::Instant::now() + PATIENCE;
    loop {
        let turns = client.chat_turns(sent.chat.id, None, None).await?.turns;
        let turn = &turns
            .first()
            .ok_or_else(|| anyhow::anyhow!("no turn"))?
            .turn;
        if turn.status.is_settled() {
            assert_eq!(turn.status, TurnStatus::Completed, "{:?}", turn.outcome);
            break;
        }
        anyhow::ensure!(
            tokio::time::Instant::now() < deadline,
            "the turn never ended"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let stdin = std::fs::read_to_string(dir.path().join("stdin.log"))?;
    let line: serde_json::Value = serde_json::from_str(stdin.trim())?;
    let prompt = line["message"]["content"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("no prompt in {stdin}"))?;
    let listed: Vec<&Path> = prompt
        .lines()
        .filter_map(|line| line.strip_prefix("- "))
        .filter_map(|line| line.split_once(" (").map(|(path, _)| Path::new(path)))
        .collect();
    assert_eq!(listed.len(), 2, "{prompt}");
    let staging = listed[0]
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| anyhow::anyhow!("no folder"))?;
    assert_eq!(
        staging.parent(),
        Some(ot_platform::files::canonicalize(&folder)?.as_path())
    );
    for path in &listed {
        // Inside the turn's folder, whatever the client called it.
        assert_eq!(path.parent().and_then(Path::parent), Some(staging));
        assert!(!path.exists(), "removed after the turn");
    }
    assert!(listed.iter().any(|path| path.ends_with("report.pdf")));
    assert!(listed.iter().any(|path| path.ends_with("x")));
    assert!(prompt.contains("(PDF file, 13 bytes)"), "{prompt}");
    assert!(prompt.contains("(ZIP file, 8 bytes)"), "{prompt}");
    let argv = std::fs::read_to_string(dir.path().join("argv.log"))?;
    assert!(
        argv.contains(&format!("--add-dir {}", staging.display())),
        "{argv}"
    );
    let read = std::fs::read_to_string(dir.path().join("staged.log"))?;
    assert!(read.contains("one;") && read.contains("two;"), "{read}");
    Ok(())
}

#[tokio::test]
async fn a_driver_without_images_refuses_them() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let otd = Daemon::start_with_env(
        dir.path(),
        FAST,
        &[],
        &[(ot_platform::HOME_VAR, dir.path())],
    )
    .await?;
    let client = otd.unix().await?;
    let image = client
        .attachment_upload("shot.png".to_owned(), Base64Bytes(png(32)))
        .await?;
    let capabilities = client.chat_capabilities().await?;
    let without = capabilities
        .iter()
        .find(|caps| !caps.images)
        .ok_or_else(|| anyhow::anyhow!("every driver takes images"))?;
    assert!(
        capabilities
            .iter()
            .any(|caps| caps.id == "claude" && caps.images)
    );
    let refused = client
        .chat_send(
            None,
            "look".to_owned(),
            Some(without.id.clone()),
            None,
            Some(vec![image.id]),
        )
        .await;
    assert!(is_code(&refused, codes::INVALID), "{refused:?}");
    assert_eq!(
        client.attachment_get(image.id).await?.attachment.turn_id,
        None
    );
    Ok(())
}
