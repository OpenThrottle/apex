//! Performing the effects of the host picker and a repository's host weights (plan 01a2a1cb, R12).

use std::collections::BTreeMap;

use ot_client::domain::{CheckoutKind, Repository, RepositoryId, SettingKey, SettingsScope};

use super::Out;
use crate::app::Event;
use crate::client::{AppClient, Fallible};
use crate::effect::Effect;
use crate::host_choice::{HostOption, parse_weights, weights_value};

/// The weights a repository's settings give its environments.
pub(crate) async fn read_weights<C: AppClient>(
    client: &C,
    repository_id: RepositoryId,
) -> Fallible<BTreeMap<String, u8>> {
    let entry = client
        .get_setting(
            SettingsScope::Repository(repository_id),
            SettingKey::ProjectHostWeights,
        )
        .await?;
    Ok(parse_weights(&entry.value))
}

/// Whether `there` is the same repository as `here`: the same remote, or with no remote on
/// either side, the same name (as `delegate_chat` matches them).
pub(crate) fn same_repository(here: &Repository, there: &Repository) -> bool {
    match (&here.remote_url, &there.remote_url) {
        (Some(a), Some(b)) => a == b,
        (None, None) => here.name == there.name,
        _ => false,
    }
}

/// `client`'s own repository like `here`, with its primary checkout: where a thread started
/// there works.
pub(crate) async fn find_on<C: AppClient>(
    client: &C,
    here: &Repository,
    id: &str,
    name: &str,
) -> Fallible<Option<HostOption>> {
    let repositories = client.repository_list(false).await?;
    let Some(there) = repositories
        .iter()
        .find(|repository| same_repository(here, repository))
    else {
        return Ok(None);
    };
    let checkouts = client.checkout_list(Some(there.id)).await?;
    Ok(checkouts
        .iter()
        .find(|checkout| checkout.kind == CheckoutKind::Primary && checkout.missing_since.is_none())
        .map(|checkout| HostOption {
            id: id.to_owned(),
            name: name.to_owned(),
            repository_id: there.id,
            checkout_id: checkout.id,
        }))
}

pub(super) async fn perform<C: AppClient>(client: &C, effect: Effect, out: &Out) {
    match effect {
        Effect::LoadHostWeights { repository_id } => {
            if let Ok(weights) = read_weights(client, repository_id).await {
                out.send(Event::HostWeights {
                    repository_id,
                    weights,
                });
            }
        }
        Effect::SetHostWeights {
            repository_id,
            weights,
        } => {
            let result = client
                .set_setting(
                    SettingsScope::Repository(repository_id),
                    SettingKey::ProjectHostWeights,
                    weights_value(&weights),
                )
                .await;
            match result {
                Ok(entry) => out.send(Event::HostWeights {
                    repository_id,
                    weights: parse_weights(&entry.value),
                }),
                Err(failure) => {
                    out.failed(&failure);
                    // Show what is stored, not what was typed.
                    if let Ok(weights) = read_weights(client, repository_id).await {
                        out.send(Event::HostWeights {
                            repository_id,
                            weights,
                        });
                    }
                }
            }
        }
        _ => {}
    }
}
