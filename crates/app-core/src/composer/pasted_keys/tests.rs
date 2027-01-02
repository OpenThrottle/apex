use ot_client::domain::{ChatId, ChatSecretId, UnixMillis};

use super::*;
use crate::chat_list::tests::chat;
use crate::composer::Event;
use crate::composer::tests::imaging;

const NEW: ComposerDraftTarget = ComposerDraftTarget::New { plan_id: None };

/// A made-up value, put together here so that no scanner takes the source for a leak.
fn value(n: u32) -> String {
    format!("{}madeUp{n}x5y6Z7w8V9u0T1s2R3q4", "sk-ant-")
}

fn key(name: &str, n: u32) -> PastedKey {
    PastedKey {
        name: name.to_owned(),
        label: "Anthropic API key".to_owned(),
        value: SecretText::new(value(n)),
        line: SecretText::new(format!("{name}={}", value(n))),
    }
}

/// A new thread's composer that can send "look", on a daemon that takes secrets.
fn composer() -> ComposerScreen {
    let mut screen = imaging();
    screen.update(Event::TakesSecrets(true));
    screen
}

fn open(screen: &mut ComposerScreen, chat_id: Option<ChatId>) {
    screen.update(Event::Opened {
        chat_id,
        chat: None,
        plan_id: None,
    });
}

fn act(screen: &mut ComposerScreen, input: PastedKeysInput) -> Vec<Effect> {
    screen.update(Event::PastedKeys(input))
}

fn paste(screen: &mut ComposerScreen, keys: Vec<PastedKey>) {
    assert_eq!(act(screen, PastedKeysInput::Pasted { keys }), []);
}

fn view(screen: &ComposerScreen) -> PastedKeysView {
    screen.view(false).pasted_keys
}

fn id(screen: &ComposerScreen, at: usize) -> String {
    view(screen).keys[at].id.clone()
}

fn file(chat_id: ChatId, name: &str) -> ChatSecretFile {
    ChatSecretFile {
        id: ChatSecretId::new_v7(),
        chat_id,
        name: name.to_owned(),
        path: format!("/secrets/{name}"),
        created_at: UnixMillis(1),
        expires_at: UnixMillis(2),
        removed_at: None,
    }
}

fn prompt_and_secrets(effects: &[Effect]) -> Option<(&str, &[NewChatSecret])> {
    effects.iter().find_map(|effect| match effect {
        Effect::SendChat {
            prompt, secrets, ..
        } => Some((prompt.as_str(), secrets.as_slice())),
        _ => None,
    })
}

#[test]
fn a_chip_has_its_value_only_while_shown_and_no_draft_or_log_has_it() {
    let mut screen = composer();
    paste(&mut screen, vec![key("A", 1)]);
    let saved = format!("{:?}", screen.sync_drafts(true));
    assert!(!saved.contains(&value(1)) && !screen.draft().contains(&value(1)));
    let chip = view(&screen).keys[0].clone();
    assert!(!value(1).contains(&chip.hint) && chip.shown.is_none());
    let key_id = chip.id;
    act(
        &mut screen,
        PastedKeysInput::Reveal {
            key_id,
            shown: true,
        },
    );
    let shown = view(&screen);
    let text = shown.keys[0].shown.as_ref().map(SecretText::expose);
    assert_eq!(text, Some(value(1).as_str()));
    assert!(!format!("{shown:?}").contains(&value(1)));
}

#[test]
fn a_new_thread_takes_its_keys_with_the_first_message() {
    let mut screen = composer();
    paste(&mut screen, vec![key("A", 1), key("B", 2)]);
    let held = screen.view(false);
    assert!(!held.can_send);
    assert!(held.pasted_keys.note.starts_with("Secure the keys"));
    assert_eq!(held.pasted_keys.secure_label.as_deref(), Some("Secure all"));
    assert_eq!(prompt_and_secrets(&screen.update(Event::SendTapped)), None);

    assert_eq!(act(&mut screen, PastedKeysInput::SecureAll), []);
    assert!(view(&screen).keys.iter().all(|key| key.secured));
    assert!(screen.view(false).can_send);
    let effects = screen.update(Event::SendTapped);
    let (prompt, secrets) = prompt_and_secrets(&effects).expect("sent");
    assert_eq!(prompt, "look");
    assert_eq!(secrets.len(), 2);
    assert_eq!(secrets[1].value.expose(), value(2));
    assert!(!format!("{effects:?}").contains("madeUp"));

    screen.update(Event::Sent {
        token: 1,
        chat: chat("look", 1, false),
    });
    open(&mut screen, None);
    assert!(view(&screen).keys.is_empty());
}

#[test]
fn a_new_thread_that_was_not_sent_keeps_its_keys_and_says_why() {
    let mut screen = composer();
    paste(&mut screen, vec![key("A", 1)]);
    act(&mut screen, PastedKeysInput::SecureAll);
    screen.update(Event::SendTapped);
    screen.update(Event::SendFailed {
        token: 1,
        failure: ClientFailure::new(FailureKind::MethodNotFound, "no such method"),
    });
    let after = screen.view(false);
    assert_eq!(after.draft, "look");
    assert_eq!(after.pasted_keys.keys.len(), 1);
    assert!(after.can_send, "again");
}

#[test]
fn securing_in_a_thread_leaves_a_reference_in_its_draft() {
    let mut screen = composer();
    let (here, other) = (ChatId::new_v7(), ChatId::new_v7());
    open(&mut screen, Some(here));
    screen.set_thread_secrets(Some((true, &[])));
    screen.update(Event::DraftChanged("use it".to_owned()));
    paste(&mut screen, vec![key("A", 1)]);
    let effects = act(&mut screen, PastedKeysInput::SecureAll);
    let [
        Effect::SecureKeys {
            chat_id,
            locals,
            secrets,
        },
    ] = effects.as_slice()
    else {
        panic!("{effects:?}");
    };
    assert_eq!((*chat_id, secrets.len()), (here, 1));
    assert!(!screen.view(false).can_send, "not before the file is there");

    // Refused: the chip is back.
    screen.update(Event::KeysSecured {
        locals: locals.clone(),
        result: Err(ClientFailure::new(FailureKind::Other, "disk full")),
    });
    assert_eq!(view(&screen).error.as_deref(), Some("disk full"));
    act(&mut screen, PastedKeysInput::SecureAll);

    // The answer comes with another thread on screen.
    open(&mut screen, Some(other));
    screen.update(Event::KeysSecured {
        locals: locals.clone(),
        result: Ok(vec![file(here, "A")]),
    });
    assert_eq!(screen.draft(), "");
    open(&mut screen, Some(here));
    let line = secret_file_reference("A", "/secrets/A");
    assert_eq!(screen.draft(), format!("use it\n\n{line}\n"));
    assert!(view(&screen).keys.is_empty());
}

#[test]
fn a_name_taken_twice_asks_for_another_or_to_replace() {
    let mut screen = composer();
    let here = ChatId::new_v7();
    open(&mut screen, Some(here));
    let live = [file(here, "LIVE")];
    screen.set_thread_secrets(Some((true, &live)));
    paste(&mut screen, vec![key("A", 1), key("A", 2), key("LIVE", 3)]);
    let problems: Vec<bool> = view(&screen)
        .keys
        .iter()
        .map(|key| key.can_replace)
        .collect();
    assert_eq!(problems, [false, true, true]);
    assert!(view(&screen).note.starts_with("A needs another name"));
    assert_eq!(act(&mut screen, PastedKeysInput::SecureAll), []);

    let key_id = id(&screen, 1);
    let name = "B c".to_owned();
    act(&mut screen, PastedKeysInput::Rename { key_id, name });
    let bad = view(&screen).keys[1].clone();
    assert!(bad.problem.is_some() && !bad.can_replace);
    let (key_id, name) = (bad.id, "A".to_owned());
    act(&mut screen, PastedKeysInput::Rename { key_id, name });
    let key_id = id(&screen, 1);
    act(&mut screen, PastedKeysInput::Replace { key_id });
    let key_id = id(&screen, 1);
    act(&mut screen, PastedKeysInput::Replace { key_id });

    let effects = act(&mut screen, PastedKeysInput::SecureAll);
    let [Effect::SecureKeys { secrets, .. }] = effects.as_slice() else {
        panic!("{effects:?}");
    };
    assert_eq!(secrets.len(), 2);
    assert_eq!(secrets[0].value.expose(), value(2));
    assert!(secrets[1].name == "LIVE" && secrets[1].replace);
}

#[test]
fn paste_as_is_remove_and_discard() {
    let mut screen = composer();
    paste(&mut screen, vec![key("A", 1), key("B", 2)]);
    let key_id = id(&screen, 0);
    act(&mut screen, PastedKeysInput::PasteAsIs { key_id });
    assert!(screen.draft().contains(&format!("A={}", value(1))));
    let discarded = screen.discard_draft().expect("something");
    assert!(view(&screen).keys.is_empty());
    assert!(screen.restore_draft(discarded));
    assert_eq!(view(&screen).keys.len(), 1);
    let key_id = id(&screen, 0);
    act(&mut screen, PastedKeysInput::Remove { key_id });
    assert!(view(&screen).keys.is_empty() && screen.view(false).can_send);
}

#[test]
fn keys_stay_with_their_draft_and_an_old_daemon_takes_none() {
    let mut screen = composer();
    assert!(screen.view(false).can_secure_keys);
    paste(&mut screen, vec![key("A", 1)]);
    open(&mut screen, Some(ChatId::new_v7()));
    assert!(view(&screen).keys.is_empty());
    screen.set_thread_secrets(Some((false, &[])));
    assert!(!screen.view(false).can_secure_keys, "the thread's daemon");
    open(&mut screen, None);
    assert_eq!(screen.draft_target(), NEW);
    assert_eq!(view(&screen).keys.len(), 1);
    screen.update(Event::TakesSecrets(false));
    assert!(!screen.view(false).can_secure_keys);
}
