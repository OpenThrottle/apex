use ot_client::domain::UnixMillis;
use ot_client::{OnePasswordFailure, SecretReferenceUse};

use super::*;
use crate::IssueCredentialInput;

const AT: &str = "op://Work/Linear/key";

fn online() -> SecretsSettings {
    let mut model = SecretsSettings::new();
    model.set_online(true);
    model
}

fn loaded(status: OnePasswordStatus) -> SecretsSettings {
    let mut model = online();
    assert_eq!(
        model.update(Event::Input(SecretsInput::Open)),
        [Effect::LoadSecretsStatus]
    );
    model.update(Event::Loaded(status));
    model
}

fn save(secret: &str) -> Intent {
    Intent::IssueSettings {
        input: IssueSettingsInput::CredentialSubmitted {
            tracker: "linear".to_owned(),
            credential: IssueCredentialInput {
                username: String::new(),
                secret: secret.to_owned(),
            },
        },
    }
}

fn checked(problem: Option<SecretCheckProblem>) -> Event {
    Event::Checked {
        reference: AT.to_owned(),
        result: Ok(SecretCheck {
            ok: problem.is_none(),
            error: problem.map(|_| "why".to_owned()),
            problem,
        }),
    }
}

fn field(model: &SecretsSettings, text: &str) -> CredentialFieldView {
    credential_field(text, &model.checks())
}

#[test]
fn a_secret_is_saved_at_once_and_a_reference_after_its_check() {
    let mut model = online();
    let secret = save("lin_api_0123456789");
    assert_eq!(model.hold(secret.clone(), ""), Ok(secret));
    assert!(!field(&model, "lin_api_0123456789").reference);

    let reference = save(" op://Work/Linear/key\n");
    assert_eq!(
        model.hold(reference.clone(), ""),
        Err(vec![Effect::CheckSecretReference {
            reference: AT.to_owned()
        }])
    );
    // Pressed again meanwhile: nothing more.
    assert_eq!(model.hold(reference.clone(), ""), Err(Vec::new()));
    let view = field(&model, AT);
    assert!(view.reference && view.checking && view.blocks_save && !view.can_check);
    assert!(model.release().is_empty());

    model.update(checked(None));
    assert_eq!(model.release(), [(vec![AT.to_owned()], reference.clone())]);
    assert!(model.release().is_empty(), "once");
    assert_eq!(field(&model, AT).tone, Tone::Success);
    assert_eq!(model.hold(reference.clone(), ""), Ok(reference));
}

#[test]
fn an_unreachable_1password_offers_save_anyway() {
    for event in [
        checked(Some(SecretCheckProblem::Unavailable)),
        Event::Checked {
            reference: AT.to_owned(),
            result: Err(ClientFailure::new(
                crate::client::FailureKind::TimedOut,
                "the call failed",
            )),
        },
    ] {
        let mut model = online();
        assert!(model.hold(save(AT), "").is_err());
        model.update(event);
        assert!(model.release().is_empty(), "the user decides");
        let view = field(&model, AT);
        assert!(view.save_anyway && !view.blocks_save && view.can_check);
        assert!(view.message.is_some());
        assert_eq!(save_label("Save key", &[view]), "Save key anyway");
        assert_eq!(model.hold(save(AT), ""), Ok(save(AT)));
        // On another page it is asked again.
        model.forget_checks();
        assert!(model.hold(save(AT), "").is_err());
    }
}

#[test]
fn a_reference_that_names_nothing_or_is_malformed_cannot_be_saved() {
    let mut model = online();
    let malformed = "op://Work/R&D/token";
    let view = field(&model, malformed);
    assert!(view.reference && view.blocks_save && !view.can_check);
    assert!(view.message.is_some_and(|why| why.contains("item's ID")));
    assert_eq!(model.hold(save(malformed), ""), Err(Vec::new()));

    assert!(model.hold(save(AT), "").is_err());
    model.update(checked(Some(SecretCheckProblem::NotFound)));
    assert!(model.release().is_empty());
    let view = field(&model, AT);
    assert!(view.blocks_save && !view.save_anyway && view.can_check);
    assert_eq!(save_label("Save", &[view]), "Save");
    assert_eq!(model.hold(save(AT), ""), Err(Vec::new()));
}

#[test]
fn a_key_changed_while_it_was_held_is_not_saved() {
    let intent = Intent::LocalModels {
        input: crate::local_models_settings::LocalModelsInput::SaveKey,
    };
    let mut model = online();
    assert!(model.hold(intent.clone(), AT).is_err());
    model.update(checked(None));
    let ready = model.release();
    let (references, held) = &ready[0];
    assert!(SecretsSettings::still_saves(references, held, AT));
    assert!(!SecretsSettings::still_saves(references, held, "sk-half"));
}

#[test]
fn losing_the_daemon_drops_what_was_held() {
    let mut model = online();
    assert!(model.hold(save(AT), "").is_err());
    model.set_online(false);
    model.set_online(true);
    assert!(!field(&model, AT).checking);
    model.update(checked(None));
    assert!(model.release().is_empty());
}

#[test]
fn a_connect_server_is_saved_with_its_address_and_the_others_at_once() {
    let mut model = loaded(OnePasswordStatus::default());
    let pick = |id: &str| Event::Input(SecretsInput::ModeChosen { id: id.to_owned() });
    assert!(model.update(pick("connect")).is_empty());
    let view = model.view();
    assert!(view.host.is_some() && view.account.is_none() && view.token.is_some());
    let host = "https://connect.example.com";
    let config = OnePasswordConfig {
        mode: OnePasswordMode::Connect,
        account: None,
        connect_host: Some(host.to_owned()),
    };
    assert_eq!(
        model.update(Event::Input(SecretsInput::HostCommitted {
            text: format!(" {host} ")
        })),
        [Effect::SaveSecretsSettings {
            update: OnePasswordUpdate {
                config: Some(config.clone()),
                token: None
            }
        }]
    );
    assert!(!model.view().can_edit, "one change at a time");
    model.update(Event::Saved(OnePasswordStatus {
        config,
        ..OnePasswordStatus::default()
    }));
    let sent = model.update(pick("service-account"));
    assert!(
        matches!(&sent[..], [Effect::SaveSecretsSettings { update }]
            if update.config.as_ref().is_some_and(|config|
                config.mode == OnePasswordMode::ServiceAccount && config.connect_host.is_some())),
        "{sent:?}"
    );
}

#[test]
fn a_token_is_sent_once_and_never_printed() {
    let mut model = loaded(OnePasswordStatus {
        config: OnePasswordConfig {
            mode: OnePasswordMode::ServiceAccount,
            ..OnePasswordConfig::default()
        },
        ..OnePasswordStatus::default()
    });
    let input = SecretsInput::TokenSubmitted {
        token: " ops_a_token ".to_owned(),
    };
    assert!(!format!("{input:?}").contains("ops_a"));
    let sent = model.update(Event::Input(input));
    assert!(matches!(&sent[..], [Effect::SaveSecretsSettings { update }]
            if update.token.as_ref().and_then(|t| t.token.as_deref()) == Some("ops_a_token")));
    assert!(!format!("{sent:?}{model:?}{:?}", model.view()).contains("ops_a"));
}

#[test]
fn each_problem_has_a_row_with_what_to_do() {
    let row = |model: &SecretsSettings, id: &str| {
        model
            .view()
            .status
            .into_iter()
            .find(|row| row.id == id)
            .unwrap_or_else(|| panic!("no {id}"))
    };
    let unused = loaded(OnePasswordStatus::default());
    assert_eq!(row(&unused, "op").status_tone, Tone::Neutral);
    assert!(
        row(&unused, "op")
            .description
            .contains("developer.1password.com")
    );
    assert_eq!(row(&unused, "sign-in").status_label, "Not in use");

    let broken = loaded(OnePasswordStatus {
        op_installed: true,
        set_up: true,
        problem: Some("no token: save one".to_owned()),
        last_failure: Some(OnePasswordFailure {
            at: UnixMillis(1),
            message: "unlock its app".to_owned(),
        }),
        ..OnePasswordStatus::default()
    });
    assert_eq!(row(&broken, "sign-in").description, "no token: save one");
    assert_eq!(row(&broken, "last-read").description, "unlock its app");
}

#[test]
fn the_page_lists_what_uses_a_reference() {
    let model = loaded(OnePasswordStatus {
        uses: vec![
            SecretReferenceUse {
                field: SecretField::McpServer,
                owner: "github".to_owned(),
                detail: Some("Authorization".to_owned()),
                repository: None,
                reference: "op://Work/GitHub/token".to_owned(),
            },
            SecretReferenceUse {
                field: SecretField::IssueTracker,
                owner: "Linear".to_owned(),
                detail: None,
                repository: Some("apex".to_owned()),
                reference: AT.to_owned(),
            },
        ],
        ..OnePasswordStatus::default()
    });
    let uses: Vec<_> = model
        .view()
        .uses
        .into_iter()
        .map(|used| (used.label, used.place, used.field.can_check))
        .collect();
    assert_eq!(
        uses,
        [
            (
                "github, Authorization".to_owned(),
                "MCP server".to_owned(),
                true
            ),
            (
                "Linear".to_owned(),
                "Issue tracker, only in apex".to_owned(),
                true
            ),
        ]
    );
}

#[test]
fn a_device_that_is_not_the_daemons_own_reads_and_changes_nothing() {
    let mut model = online();
    model.set_read_only(true);
    assert!(model.update(Event::Input(SecretsInput::Open)).is_empty());
    assert_eq!(
        model.view().disabled_reason.as_deref(),
        Some(READ_ONLY_REASON)
    );
    // The daemon refuses the save itself, with its own reason.
    assert_eq!(model.hold(save(AT), ""), Ok(save(AT)));
}

#[test]
fn a_threads_secret_is_held_only_when_it_is_a_reference() {
    let answer = |value: &str| Intent::AnswerSecret {
        turn_id: "t".to_owned(),
        request_id: "r".to_owned(),
        answer: ot_client::SecretAnswer::Save {
            value: value.to_owned(),
        },
    };
    let mut model = online();
    let typed = answer("sk_live_hunter2hunter2");
    assert_eq!(model.hold(typed.clone(), ""), Ok(typed));
    assert!(!format!("{model:?}").contains("hunter2"));

    assert!(model.hold(answer(AT), "").is_err());
    model.update(checked(None));
    assert_eq!(model.release(), [(vec![AT.to_owned()], answer(AT))]);
}
