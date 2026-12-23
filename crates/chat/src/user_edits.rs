//! What the user edited in the Files view since the thread's last turn (plan 01a29eaa, decision
//! 12): `chat.files.write` records each saved path, and the next turn start tells the agent in one
//! line ahead of its prompt. The stored prompt (the transcript's) stays as typed, and every driver
//! gets the same line.

use ot_store::Store;
use ot_store::domain::{Chat, CheckoutId};

/// The line for `edits` (a checkout and a path in it each). `repository_of` names a checkout's
/// repository; it is used only when the thread has several (`several`), so the agent can tell
/// two `src/lib.rs` apart. `None` when nothing was edited.
#[must_use]
pub fn user_edits_line(
    edits: &[(CheckoutId, String)],
    several: bool,
    repository_of: impl Fn(CheckoutId) -> Option<String>,
) -> Option<String> {
    if edits.is_empty() {
        return None;
    }
    let mut shown: Vec<String> = Vec::new();
    for (checkout, path) in edits {
        let name = match (several, repository_of(*checkout)) {
            (true, Some(repository)) => format!("{repository}/{path}"),
            _ => path.clone(),
        };
        if !shown.contains(&name) {
            shown.push(name);
        }
    }
    Some(format!(
        "The user edited these files since your last turn: {}",
        shown.join(", ")
    ))
}

/// Take the chat's recorded edits and build the line; the rows are deleted, so one turn start gets
/// them. A store failure is logged and reads as no edits.
pub async fn take_user_edits_line(store: &Store, chat: &Chat) -> Option<String> {
    let edits = match store.take_chat_user_edits(chat.id).await {
        Ok(edits) => edits,
        Err(err) => {
            tracing::warn!(%err, chat = %chat.id, "could not read the chat's user edits");
            return None;
        }
    };
    let several = chat.targets.len() > 1;
    let mut names = std::collections::HashMap::new();
    if several {
        for (checkout, _) in &edits {
            if names.contains_key(checkout) {
                continue;
            }
            let name = match store.get_checkout(*checkout).await {
                Ok(Some(found)) => store
                    .get_repository(found.repository_id)
                    .await
                    .ok()
                    .flatten()
                    .map(|repository| repository.name),
                _ => None,
            };
            names.insert(*checkout, name);
        }
    }
    user_edits_line(&edits, several, |id| names.get(&id).cloned().flatten())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_line_names_each_file_once_and_the_repository_only_for_several() {
        let (a, b) = (CheckoutId::new_v7(), CheckoutId::new_v7());
        let edits = vec![
            (a, "a.rs".to_owned()),
            (b, "a.rs".to_owned()),
            (a, "a.rs".to_owned()),
        ];
        let name = |id| Some(if id == a { "app" } else { "lib" }.to_owned());
        assert_eq!(
            user_edits_line(&edits, false, name).as_deref(),
            Some("The user edited these files since your last turn: a.rs")
        );
        assert_eq!(
            user_edits_line(&edits, true, name).as_deref(),
            Some("The user edited these files since your last turn: app/a.rs, lib/a.rs")
        );
        assert_eq!(user_edits_line(&[], true, name), None);
    }
}
