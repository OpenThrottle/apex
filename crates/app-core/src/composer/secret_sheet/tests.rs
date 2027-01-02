use ot_client::NewChatSecret;
use ot_client::domain::ChatId;

use super::*;
use crate::composer::tests::imaging;
use crate::composer::{Event, MentionKey, PastedKeysInput};

const VALUE: &str = "hunter2-hunter2";
const REFERENCE: &str = "op://Work/Stripe/key";

/// A new thread's composer with an empty draft, on a daemon that takes secrets.
fn composer() -> ComposerScreen {
    let mut screen = imaging();
    screen.update(Event::TakesSecrets(true));
    draft(&mut screen, "");
    screen
}

fn draft(screen: &mut ComposerScreen, text: &str) -> Vec<Effect> {
    screen.update(Event::DraftChanged(text.to_owned()))
}

/// The open sheet's name, and whether it says that something was cleared.
fn sheet(screen: &ComposerScreen) -> Option<(String, bool)> {
    let sheet = screen.view(false).secret_sheet?;
    Some((sheet.name, sheet.notice.is_some()))
}

fn add(screen: &mut ComposerScreen, name: &str, value: &str) -> Vec<Effect> {
    screen.update(Event::PastedKeys(PastedKeysInput::Add {
        name: name.to_owned(),
        value: SecretText::new(value.to_owned()),
    }))
}

fn open(screen: &mut ComposerScreen, chat_id: Option<ChatId>) {
    screen.update(Event::Opened {
        chat_id,
        chat: None,
        plan_id: None,
    });
}

fn slash_names(screen: &ComposerScreen) -> Vec<String> {
    let commands = screen.view(false).slash_commands;
    commands.into_iter().map(|command| command.name).collect()
}

#[test]
fn a_value_typed_after_the_name_is_cleared_and_never_saved_or_sent() {
    for (text, name) in [
        (format!("/secret KEY {VALUE}"), "KEY"),
        (format!("  /Secret\tKEY={VALUE}"), "KEY"),
        (format!("/secret KEY: {VALUE}"), "KEY"),
        (format!("/secret stripe-key {VALUE}"), "stripe-key"),
        (format!("/secret KEY -----BEGIN\n{VALUE}\n-----END"), "KEY"),
        (format!("/secret KEY\n{VALUE}"), "KEY"),
        (format!("use /secret MY_KEY {VALUE}"), "MY_KEY"),
        // A key in the name's place is not shown, or used, as a name.
        (
            format!("/secret {}madeUp1x5y6Z7w8V9u0T1s2R3q4", "sk-ant-"),
            "",
        ),
    ] {
        let mut screen = composer();
        let mut effects = draft(&mut screen, &text);
        assert_eq!(sheet(&screen), Some((name.to_owned(), true)), "{text}");
        effects.extend(screen.sync_drafts(true));
        effects.extend(screen.update(Event::SendTapped));
        let said = format!("{effects:?}{:?}", screen.view(false));
        assert!(!said.contains(VALUE) && !said.contains("madeUp"), "{said}");
        assert!(!screen.draft().contains('/'), "{:?}", screen.draft());
    }
}

#[test]
fn typing_the_name_waits_for_what_follows_it() {
    let mut screen = composer();
    for text in ["/secret", "/secret ", "/secret K", "/secret KEY"] {
        draft(&mut screen, text);
        assert_eq!(sheet(&screen), None, "{text}");
        let saved = format!("{:?}", screen.sync_drafts(true));
        assert!(!saved.contains("secret"), "{saved}");
    }
    let revision = screen.view(false).draft_revision;
    draft(&mut screen, "/secret KEY ");
    assert_eq!(sheet(&screen), Some(("KEY".to_owned(), false)));
    assert_eq!(screen.draft(), "");
    assert!(
        screen.view(false).draft_revision > revision,
        "the field too"
    );
    // What was typed before the sheet took the keyboard.
    draft(&mut screen, "/secret KEY hun");
    assert_eq!(sheet(&screen), Some(("KEY".to_owned(), true)));
    assert_eq!(screen.draft(), "");
}

#[test]
fn the_rest_of_the_message_stays() {
    let mut screen = composer();
    draft(&mut screen, "first\n/secret KEY\nlast\nline");
    assert_eq!(sheet(&screen), Some(("KEY".to_owned(), true)), "a paste");
    let mut screen = composer();
    draft(&mut screen, "first\n\nlast\nline");
    draft(&mut screen, "first\n/secret KEY\nlast\nline");
    assert_eq!(sheet(&screen), None);
    draft(&mut screen, "first\n/secret KEY a\nb\nlast\nline");
    assert_eq!(screen.draft(), "first\nlast\nline");
    assert_eq!(screen.view(false).draft_caret, 5);
    for text in [
        "how does /secret work here",
        "see /secrets and a/secret b",
        "/secretive KEY x",
    ] {
        let mut screen = composer();
        draft(&mut screen, text);
        assert_eq!((sheet(&screen), screen.draft()), (None, text));
        assert_eq!(without_commands(text), text);
    }
}

#[test]
fn sending_it_opens_the_sheet_and_sends_nothing() {
    for (text, name, left) in [
        ("/secret", "", ""),
        ("/secret KEY", "KEY", ""),
        ("fix it\n/secret KEY", "KEY", "fix it"),
    ] {
        let mut screen = composer();
        draft(&mut screen, text);
        assert!(screen.view(false).can_send, "{text}");
        assert_eq!(screen.update(Event::SendTapped), [], "{text}");
        assert_eq!(sheet(&screen), Some((name.to_owned(), false)));
        assert_eq!(screen.draft(), left);
        assert!(!screen.view(false).sending);
    }
}

#[test]
fn a_long_paste_after_the_command_is_no_file() {
    let mut screen = composer();
    let effects = screen.update(Event::TextPasted {
        text: format!("/secret KEY {}", "line of a key\n".repeat(3000)),
        selection_start: 0,
        selection_end: 0,
    });
    assert_eq!(effects, []);
    assert_eq!(sheet(&screen), Some(("KEY".to_owned(), true)));
    assert!(screen.view(false).attachments.is_empty() && screen.draft().is_empty());
}

#[test]
fn the_menu_has_it_anywhere_and_over_an_agent_s_own() {
    let mut screen = composer();
    draft(&mut screen, "/sec");
    let command = |name: &str| ot_client::domain::AgentCommand {
        name: name.to_owned(),
        description: "The agent's".to_owned(),
    };
    let (checkout_ids, driver) = screen.skills_key();
    screen.update(Event::AgentCommandsLoaded {
        checkout_ids,
        driver,
        result: Ok(vec![command("Secret"), command("section")]),
    });
    assert_eq!(slash_names(&screen), ["/secret", "/section"]);
    draft(&mut screen, "charge a card /sec");
    assert_eq!(slash_names(&screen), ["/secret"]);
    screen.update(Event::MentionKey(MentionKey::Accept));
    assert_eq!(sheet(&screen), Some((String::new(), false)));
    assert_eq!(screen.draft(), "charge a card");
    assert!(slash_names(&screen).is_empty());
}

#[test]
fn a_new_thread_takes_what_was_added_with_its_first_message() {
    let mut screen = composer();
    draft(&mut screen, "charge a card");
    for (name, value) in [("stripe-key", VALUE), ("REF", "  op://Work/Stripe/key ")] {
        screen.update(Event::PastedKeys(PastedKeysInput::OpenSheet));
        assert_eq!(add(&mut screen, name, value), []);
        assert_eq!(sheet(&screen), None);
    }
    let view = screen.view(false);
    let keys = &view.pasted_keys.keys;
    assert!(keys.iter().all(|key| key.secured && !key.pasted));
    assert_eq!(keys[0].name, "stripe_key");
    assert!(!VALUE.contains(&keys[0].hint) && !keys[0].reference);
    assert!(keys[1].reference && keys[1].hint == REFERENCE);
    assert!(!format!("{view:?}").contains(VALUE));
    let effects = screen.update(Event::SendTapped);
    let sent = effects.iter().find_map(|effect| match effect {
        Effect::SendChat {
            prompt, secrets, ..
        } => Some((prompt.as_str(), secrets.as_slice())),
        _ => None,
    });
    let secret = |name: &str, value: &str| NewChatSecret {
        name: name.to_owned(),
        value: SecretText::new(value.to_owned()),
        replace: false,
    };
    let given = [secret("stripe_key", VALUE), secret("REF", REFERENCE)];
    assert_eq!(sent, Some(("charge a card", given.as_slice())));
}

#[test]
fn in_a_thread_it_is_secured_at_once() {
    let mut screen = composer();
    open(&mut screen, Some(ChatId::new_v7()));
    screen.set_thread_secrets(Some((true, &[])));
    screen.update(Event::PastedKeys(PastedKeysInput::OpenSheet));
    let effects = add(&mut screen, "KEY", REFERENCE);
    assert!(
        matches!(effects.as_slice(), [Effect::SecureKeys { secrets, .. }] if secrets[0].value.expose() == REFERENCE),
        "{effects:?}"
    );
}

#[test]
fn nothing_is_added_that_cannot_be() {
    let mut screen = composer();
    screen.update(Event::PastedKeys(PastedKeysInput::OpenSheet));
    let key = format!("{}madeUp1x5y6Z7w8V9u0T1s2R3q4", "sk-ant-");
    for (name, value) in [
        ("", VALUE),
        ("--", VALUE),
        (key.as_str(), VALUE),
        ("KEY", " "),
        ("KEY", "op://only-a-vault"),
    ] {
        assert_eq!(add(&mut screen, name, value), []);
        assert!(sheet(&screen).is_some(), "{name}");
    }
    assert!(!screen.has_keys());
    screen.update(Event::TakesSecrets(false));
    let problem = screen.view(false).secret_sheet.and_then(|s| s.problem);
    assert!(problem.is_some_and(|why| why.contains("too old")));
    add(&mut screen, "KEY", VALUE);
    assert!(!screen.has_keys());
    // It was for this draft.
    open(&mut screen, Some(ChatId::new_v7()));
    assert_eq!(sheet(&screen), None);
}

#[test]
fn the_fields_say_what_the_name_becomes() {
    let named = |name: &str| secret_sheet_fields(name, VALUE);
    assert_eq!(named("KEY").name_note, None);
    assert!(named("KEY").ready && !named(" ").ready && !named("--").ready);
    let note = named("stripe key").name_note;
    assert_eq!(note.as_deref(), Some("It will be added as stripe_key."));
    assert!(!secret_sheet_fields("KEY", "").ready);
    assert!(secret_sheet_fields("KEY", "short").value_note.is_some());
    assert_eq!(secret_sheet_fields("KEY", "op://a").value_note, None);
}
