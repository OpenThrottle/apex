//! Every way a secret reaches a thread's agent, looked for everywhere afterwards (plan 01a2c5bb): a
//! real `otd` that logs at trace level, the app's own logic (`ot-app-core`) as its client, a fake
//! `op`, and a stand-in `claude` that prints each value it finds, as it is and in base64.

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use anyhow::Context as _;
use base64::Engine as _;
use ot_agents::testing::FakeOp;
use ot_app_core::composer_editor::{PasteAction, PasteAllows, paste_action};
use ot_app_core::driver::{self, Controller, Options, Source, ViewSink};
use ot_app_core::{
    AppView, ChatView, Intent, PastedKeysInput, ScreenView, SecretText, TurnItemView,
};
use ot_client::domain::{ChatId, CheckoutKind, TurnStatus};
use ot_client::{
    ChatStreamEvent, Client, ComposerDraftTarget, NewChatSecret, OtApiClient, SecretAnswer,
    SecretRequest, SecretRequestState,
};

use crate::chat_continue::{link, on, register, wait_idle};
use crate::common::{self, Daemon, PATIENCE, Timing, plan_with_tasks};

const TIMING: Timing = Timing {
    lease_ms: 30_000,
    stub_step_ms: 20,
};

/// Made up, and put together here so that no scanner takes the source for a leak.
fn pasted_value() -> String {
    format!("{}madeUp1x5y6Z7w8V9u0T1s2R3q4", "sk-ant-")
}
const CARD_VALUE: &str = "card-hunter2-hunter2";
const SHEET_VALUE: &str = "sheet-hunter2-hunter2";
const OP_VALUE: &str = "vault-hunter2-hunter2";
const FIRST_VALUE: &str = "first-hunter2-hunter2";
const REFERENCE: &str = "op://Work/Stripe/key";

fn values() -> [String; 5] {
    [
        CARD_VALUE.to_owned(),
        pasted_value(),
        SHEET_VALUE.to_owned(),
        OP_VALUE.to_owned(),
        FIRST_VALUE.to_owned(),
    ]
}

/// Whether a value, or its base64, is in `bytes`.
fn leaks(bytes: &[u8]) -> bool {
    // `str::contains` searches a trace log fast in a debug build too.
    let text = String::from_utf8_lossy(bytes);
    values().iter().any(|value| {
        let encoded = base64::engine::general_purpose::STANDARD.encode(value);
        // The last group differs when something follows the value.
        let encoded = encoded.trim_end_matches('=');
        [value.as_str(), &encoded[..encoded.len() - 2]]
            .iter()
            .any(|form| text.contains(form))
    })
}

/// Every file under `dir` that has one, sorted: the database, its WAL, the logs, the app's cache,
/// the agent's own notes and the private files themselves.
fn leaking(dir: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let (mut found, mut folders) = (Vec::new(), vec![dir.canonicalize()?]);
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder)? {
            let path = entry?.path();
            if path.is_dir() {
                folders.push(path);
            } else if path.is_file() {
                match std::fs::read(&path) {
                    Ok(bytes) if leaks(&bytes) => found.push(path),
                    Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
                        return Err(err.into());
                    }
                    _ => {}
                }
            }
        }
    }
    found.sort();
    Ok(found)
}

/// A stand-in `claude`. It notes its turn's grant, waits while the folder has a file `hold`, then
/// prints what its thread's private files hold: as a command's output and as its reply.
fn agent(dir: &Path) -> anyhow::Result<PathBuf> {
    let agent = dir.join("fake-claude");
    let d = dir.display();
    std::fs::write(
        &agent,
        format!(
            r#"#!/bin/sh
{probe}id='"session_id":"00000000-0000-4000-8000-000000000001"'
echo "{{\"type\":\"system\",\"subtype\":\"init\",$id}}"
printf '%s' "$OT_TURN_GRANT" > "{d}/grant.part" && mv "{d}/grant.part" "{d}/grant-$OT_CHAT_TURN_ID"
while [ -e "{d}/hold" ]; do sleep 0.05; done
all=''
for file in "{d}/thread-secrets/$OT_CHAT_ID"/*; do
  [ -f "$file" ] && all="$all $(cat "$file") $(base64 < "$file" | tr -d '\n')"
done
echo "{{\"type\":\"assistant\",\"message\":{{\"role\":\"assistant\",\"content\":[{{\"type\":\"tool_use\",\"id\":\"t1\",\"name\":\"Bash\",\"input\":{{\"command\":\"echo $all\"}}}}]}},$id}}"
echo "{{\"type\":\"user\",\"message\":{{\"role\":\"user\",\"content\":[{{\"type\":\"tool_result\",\"tool_use_id\":\"t1\",\"is_error\":false,\"content\":\"$all\"}}]}},$id}}"
echo "{{\"type\":\"assistant\",\"message\":{{\"role\":\"assistant\",\"content\":[{{\"type\":\"text\",\"text\":\"found:$all\"}}]}},$id}}"
echo "on stderr:$all" >&2
echo "{{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\"result\":\"found:$all\",$id}}"
"#,
            probe = common::FAKE_CLI_PROBE,
        ),
    )?;
    std::fs::set_permissions(&agent, std::fs::Permissions::from_mode(0o755))?;
    Ok(agent)
}

/// The app's window: its last view, and whether any view had a value in it.
#[derive(Default)]
struct Window {
    last: Mutex<Option<AppView>>,
    leaked: Mutex<bool>,
}

impl ViewSink for Window {
    fn render(&self, view: AppView) {
        if leaks(format!("{view:?}").as_bytes()) {
            *self.leaked.lock().unwrap_or_else(PoisonError::into_inner) = true;
        }
        *self.last.lock().unwrap_or_else(PoisonError::into_inner) = Some(view);
    }
}

struct App {
    controller: Controller,
    window: Arc<Window>,
}

impl App {
    fn start(otd: &Daemon, cache: PathBuf) -> Self {
        let window = Arc::new(Window::default());
        let source = Source::Daemon {
            socket: otd.socket.clone(),
        };
        let options = Options {
            cache_dir: Some(cache),
            persist_interval: Duration::from_millis(50),
            ..Options::default()
        };
        let sink: Arc<dyn ViewSink> = window.clone();
        Self {
            controller: driver::spawn(source, options, sink),
            window,
        }
    }

    /// Wait until the thread on screen has what `find` looks for.
    async fn until<T>(
        &self,
        what: &str,
        find: impl Fn(&ChatView) -> Option<T>,
    ) -> anyhow::Result<T> {
        let started = std::time::Instant::now();
        loop {
            {
                let last = self.window.last.lock();
                let last = last.unwrap_or_else(PoisonError::into_inner);
                if let Some(AppView {
                    screen: ScreenView::Chat { view, .. },
                    ..
                }) = &*last
                    && let Some(found) = find(view)
                {
                    return Ok(found);
                }
            }
            anyhow::ensure!(started.elapsed() < PATIENCE, "the app never showed {what}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn keys(&self, input: PastedKeysInput) {
        self.controller.intent(Intent::ComposerKeys { input });
    }
}

async fn start(dir: &Path, op: &FakeOp) -> anyhow::Result<Daemon> {
    let agent = agent(dir)?;
    // The fake `op` alone: never the user's own.
    let path = format!("{}:/usr/bin:/bin", op.dir().display());
    let env = [
        ("OT_CLAUDE_BIN", agent.as_path()),
        ("PATH", Path::new(&path)),
        ("RUST_LOG", Path::new("trace,hyper=info,sqlx=info")),
    ];
    Daemon::start_with_env(dir, TIMING, &[], &env).await
}

/// The grant of the chat's running turn, and the request its agent would make with it.
async fn asking(
    client: &Client,
    dir: &Path,
    chat: ChatId,
    name: &str,
) -> anyhow::Result<SecretRequest> {
    let started = std::time::Instant::now();
    loop {
        let turns = client.chat_turns(chat, None, None).await?.turns;
        let running = turns.iter().find(|t| t.turn.status == TurnStatus::Running);
        if let Some(turn) = running
            && let Ok(grant) = std::fs::read_to_string(dir.join(format!("grant-{}", turn.turn.id)))
        {
            return Ok(SecretRequest {
                grant: Some(grant),
                name: name.to_owned(),
                reason: "to call the API".to_owned(),
                ..SecretRequest::default()
            });
        }
        anyhow::ensure!(started.elapsed() < PATIENCE, "no agent is running");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn given(name: &str, value: &str) -> Vec<NewChatSecret> {
    vec![NewChatSecret {
        name: name.to_owned(),
        value: SecretText::new(value.to_owned()),
        replace: false,
    }]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_value_is_only_ever_in_its_own_private_file() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let op = FakeOp::printing(OP_VALUE)?;
    let work = dir.path().join("work");
    std::fs::create_dir(&work)?;
    let hold = dir.path().join("hold");
    std::fs::write(&hold, "")?;
    let otd = start(dir.path(), &op).await?;
    let client = otd.unix().await?;
    let target = register(&client, "app", None, &work, CheckoutKind::Primary).await?;
    let sent = client
        .chat_send(None, "begin".to_owned(), None, on(target), None)
        .await?;
    let chat = sent.chat.id;
    let mut events = client.chat_subscribe(chat, Some(0)).await?;
    let heard = tokio::spawn(async move {
        let mut heard = String::new();
        while let Ok(Some(event)) =
            tokio::time::timeout(Duration::from_secs(90), events.next()).await
        {
            let Ok(event) = event else { break };
            heard.push_str(&format!("{event:?}\n"));
            if matches!(&event, ChatStreamEvent::Event { event } if event.kind == "text"
                && event.payload.to_string().contains("found:"))
            {
                break;
            }
        }
        heard
    });

    let app = App::start(&otd, dir.path().join("app-cache"));
    app.controller.intent(Intent::OpenChat {
        chat_id: Some(chat.to_string()),
    });

    // 1. The card. The agent's call waits for the answer.
    let ask = asking(&client, dir.path(), chat, "CARD").await?;
    let agents = otd.unix().await?;
    let waiting = tokio::spawn(async move { agents.chat_secrets_request(ask).await });
    let request_id = app
        .until("the card", |view| {
            let mut items = view.turns.iter().flat_map(|turn| &turn.items);
            items.find_map(|item| match item {
                TurnItemView::SecretPrompt {
                    request_id,
                    can_respond: true,
                    ..
                } => Some(request_id.clone()),
                _ => None,
            })
        })
        .await?;
    app.controller.intent(Intent::AnswerSecret {
        turn_id: sent.turn.id.to_string(),
        request_id: request_id.clone(),
        answer: SecretAnswer::Save {
            value: CARD_VALUE.to_owned(),
        },
    });
    let given_back = waiting.await??;
    let SecretRequestState::File { path: card, .. } = &given_back else {
        anyhow::bail!("not answered: {given_back:?}");
    };
    assert_eq!(std::fs::read_to_string(card)?, CARD_VALUE);

    // 2. A pasted key.
    app.until("a composer that secures keys", |view| {
        view.composer.can_secure_keys.then_some(())
    })
    .await?;
    let allows = PasteAllows {
        secure_keys: true,
        ..PasteAllows::default()
    };
    let pasted = format!("PASTED={}", pasted_value());
    let PasteAction::Keys { keys, .. } = paste_action("", 0, 0, &pasted, &[], allows) else {
        anyhow::bail!("the key was not recognised");
    };
    app.keys(PastedKeysInput::Pasted { keys });
    app.keys(PastedKeysInput::SecureAll);
    app.until("the pasted key's file", |view| {
        view.composer.draft.contains("Secret PASTED:").then_some(())
    })
    .await?;

    // 3. `/secret`, and 4. a reference from the same sheet.
    for (name, value) in [("SHEET", SHEET_VALUE), ("VAULT", REFERENCE)] {
        let draft = app.until("the draft", |view| Some(view.composer.draft.clone()));
        let text = format!("{}\n/secret {name} {SHEET_VALUE}", draft.await?);
        app.controller.intent(Intent::SetChatDraft { text });
        app.until("the sheet", |view| {
            let sheet = view.composer.secret_sheet.as_ref()?;
            (sheet.name == name).then_some(())
        })
        .await?;
        app.keys(PastedKeysInput::Add {
            name: name.to_owned(),
            value: SecretText::new(value.to_owned()),
        });
        let line = format!("Secret {name}:");
        app.until("the secret's file", |view| {
            view.composer.draft.contains(&line).then_some(())
        })
        .await?;
    }
    assert!(op.calls().iter().any(|call| call.contains(REFERENCE)));

    // The draft is saved, then the agent prints all it can read.
    let started = std::time::Instant::now();
    let here = ComposerDraftTarget::Chat { chat_id: chat };
    loop {
        let draft = client.composer_draft_get(here).await?;
        if draft.is_some_and(|draft| draft.text.contains("Secret VAULT:")) {
            break;
        }
        anyhow::ensure!(started.elapsed() < PATIENCE, "the draft was not saved");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    std::fs::remove_file(&hold)?;
    wait_idle(&client, chat).await?;
    let session = client.chat_session(chat).await?;
    let mut files: Vec<PathBuf> = session
        .secrets
        .iter()
        .map(|f| f.path.clone().into())
        .collect();
    files.sort();
    assert_eq!(files.len(), 4, "{session:?}");

    // A new thread's first message, as its chips send it.
    let first = client
        .chat_start_with_secrets(
            "look".to_owned(),
            None,
            on(target),
            None,
            given("FIRST", FIRST_VALUE),
        )
        .await?;
    wait_idle(&client, first.chat.id).await?;
    let other = client.chat_session(first.chat.id).await?.secrets;
    files.extend(other.iter().map(|file| PathBuf::from(&file.path)));
    files.sort();

    // What an agent writes to a plan through its tools.
    let (plan, _) = plan_with_tasks(&client, 0).await?;
    let said = format!("{CARD_VALUE} and {OP_VALUE}");
    client.output_append(plan.id, said, None, None).await?;
    let output = format!("{:?}", client.output_list(plan.id, None, None, None).await?);
    assert_eq!(output.matches("[secret ").count(), 2, "{output}");

    let turns = serde_json::to_string(&client.chat_turns(chat, None, None).await?)?;
    for name in ["CARD", "PASTED", "SHEET", "VAULT"] {
        let printed = turns.matches(&format!("[secret {name}]")).count();
        assert!(printed >= 4, "the agent printed {name}: {turns}");
    }
    let heard = heard.await?;
    assert!(heard.contains("[secret CARD]"), "{heard}");
    for said in [&turns, &heard, &output] {
        assert!(!leaks(said.as_bytes()), "{said}");
    }
    assert!(
        !*app
            .window
            .leaked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    );
    assert_eq!(leaking(dir.path())?, files);

    // 5. A fork and a delegated child get none of it.
    std::fs::write(&hold, "")?;
    let sent = client
        .chat_send(Some(chat), "go on".to_owned(), None, None, None)
        .await?;
    asking(&client, dir.path(), chat, "CARD").await?;
    let fork = client.chat_fork(chat).await?.id;
    let child = client
        .chat_delegate(chat, "help".to_owned(), None, None, None, None, None)
        .await?
        .chat
        .id;
    let folder = files[0].parent().context("no folder")?.parent();
    let folder = folder.context("no folder")?;
    client
        .chat_send(Some(fork), "go on".to_owned(), None, None, None)
        .await?;
    for copy in [fork, child] {
        assert_eq!(client.chat_session(copy).await?.secrets, []);
        let turns = serde_json::to_string(&client.chat_turns(copy, None, None).await?)?;
        assert!(!turns.contains(&*folder.join(chat.to_string()).to_string_lossy()));
        // Nor does the parent's answer count for it: it has to ask, and then waits.
        let mut ask = asking(&client, dir.path(), copy, "CARD").await?;
        ask.request_id = Some(request_id.clone());
        assert!(client.chat_secrets_request(ask.clone()).await.is_err());
        ask.request_id = None;
        ask.turn_id = Some(sent.turn.id);
        assert!(client.chat_secrets_request(ask).await.is_err());
        assert!(!folder.join(copy.to_string()).exists());
    }
    std::fs::remove_file(&hold)?;
    for chat in [chat, fork, child] {
        wait_idle(&client, chat).await?;
    }
    assert_eq!(leaking(dir.path())?, files);

    // 6. After Remove it is nowhere.
    for file in session.secrets {
        app.controller.intent(Intent::RemoveSecret {
            secret_id: file.id.to_string(),
        });
    }
    client.chat_secrets_remove(other[0].id).await?;
    let started = std::time::Instant::now();
    while !client.chat_session(chat).await?.secrets.is_empty() {
        anyhow::ensure!(started.elapsed() < PATIENCE, "Remove removed nothing");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(leaking(dir.path())?, [] as [PathBuf; 0]);
    drop(app);
    Ok(())
}

/// Continue on another machine: the other `otd` gets neither the value nor the file's place.
#[tokio::test]
async fn a_moved_thread_leaves_its_secrets_behind() -> anyhow::Result<()> {
    let (here, there) = (tempfile::tempdir()?, tempfile::tempdir()?);
    let op = FakeOp::printing(OP_VALUE)?;
    let a = start(here.path(), &op).await?;
    let b = start(there.path(), &op).await?;
    let (ca, cb) = (a.unix().await?, b.unix().await?);
    link(&a, &b, "studio").await?;
    let folder = here.path().join("scratch");
    std::fs::create_dir(&folder)?;
    let target = register(&ca, "scratch", None, &folder, CheckoutKind::Primary).await?;
    let secrets = given("FIRST", FIRST_VALUE);
    let sent = ca
        .chat_start_with_secrets("look".to_owned(), None, on(target), None, secrets)
        .await?;
    wait_idle(&ca, sent.chat.id).await?;
    let file = ca.chat_session(sent.chat.id).await?.secrets.remove(0);

    let moved = ca
        .chat_continue_on(sent.chat.id, "studio".to_owned())
        .await?
        .new_chat_id;
    let turns = serde_json::to_string(&cb.chat_turns(moved, None, None).await?)?;
    assert!(turns.contains("[secret FIRST]"), "{turns}");
    assert!(turns.contains("ask for FIRST") && !turns.contains(&file.path));
    assert_eq!(cb.chat_session(moved).await?.secrets, []);
    assert_eq!(leaking(there.path())?, [] as [PathBuf; 0]);
    assert_eq!(leaking(here.path())?, [PathBuf::from(file.path)]);
    Ok(())
}
