use ot_client::Cursor;
use ot_client::domain::{ChatBulkFailure, ChatBulkResult, ChatListItem, UnixMillis};

use super::super::bulk::{ChatRestore, RestoreStep};
use super::super::tests::{item, load, screen};
use super::super::{ChatDropTarget, ChatSectionKind, Event};
use super::*;

const NOW_ISH: i64 = 1_000;

/// Five active threads, newest first, of which the first `pinned` are pinned.
fn five(pinned: usize) -> (ChatListScreen, Vec<ChatId>) {
    let rows: Vec<ChatListItem> = ["a", "b", "c", "d", "e"]
        .iter()
        .enumerate()
        .zip(0_i64..)
        .map(|((at, title), i)| item(title, NOW_ISH - i, at < pinned, false))
        .collect();
    let ids = rows.iter().map(|row| row.chat.id).collect();
    let mut screen = screen();
    load(&mut screen, rows, None);
    (screen, ids)
}

fn range(screen: &mut ChatListScreen, input: ChatRangeInput) -> Vec<Effect> {
    screen.update(Event::Range(input))
}

fn start(screen: &mut ChatListScreen, id: ChatId) {
    let chat_id = id.to_string();
    assert!(range(screen, ChatRangeInput::Start { chat_id }).is_empty());
}

fn over(screen: &mut ChatListScreen, id: ChatId) {
    let chat_id = id.to_string();
    assert!(range(screen, ChatRangeInput::Over { chat_id }).is_empty());
}

fn marked(screen: &ChatListScreen) -> Vec<String> {
    screen
        .view(None)
        .sections
        .iter()
        .flat_map(|section| &section.rows)
        .filter(|row| row.in_range)
        .map(|row| row.title.clone())
        .collect()
}

fn label(screen: &ChatListScreen) -> String {
    screen.view(None).range.map(|r| r.label).unwrap_or_default()
}

fn settled(screen: &ChatListScreen, id: ChatId) -> Chat {
    let mut chat = screen.chat(id).expect("listed").chat.clone();
    chat.settled_at = Some(UnixMillis(2_000));
    chat.pinned = false;
    chat
}

#[test]
fn a_drag_across_five_rows_is_one_bulk_call() {
    let (mut screen, ids) = five(0);
    start(&mut screen, ids[0]);
    assert_eq!(label(&screen), "Settle 1 thread");
    for id in &ids[1..] {
        over(&mut screen, *id);
    }
    assert_eq!(marked(&screen), ["a", "b", "c", "d", "e"]);
    assert_eq!(label(&screen), "Settle 5 threads");
    let effects = range(&mut screen, ChatRangeInput::Release);
    assert_eq!(
        effects,
        [Effect::BulkChats {
            ids,
            action: ChatBulkAction::Settle,
            group_id: None,
            until: None,
            from_group_id: None,
        }]
    );
    assert!(marked(&screen).is_empty() && screen.view(None).range.is_none());
}

#[test]
fn a_fast_drag_marks_the_rows_it_skipped_and_dragging_back_unmarks() {
    let (mut screen, ids) = five(0);
    start(&mut screen, ids[3]);
    over(&mut screen, ids[0]);
    assert_eq!(marked(&screen), ["a", "b", "c", "d"], "upwards too");
    over(&mut screen, ids[2]);
    assert_eq!(marked(&screen), ["c", "d"]);
    let effects = range(&mut screen, ChatRangeInput::Release);
    assert!(
        matches!(&effects[..], [Effect::BulkChats { ids: sent, .. }] if sent[..] == ids[2..=3]),
        "{effects:?}"
    );
}

#[test]
fn a_press_and_release_is_the_rows_own_action() {
    let (mut screen, ids) = five(0);
    start(&mut screen, ids[1]);
    let chat_id = ids[1];
    assert_eq!(
        range(&mut screen, ChatRangeInput::Release),
        [Effect::SettleChat { chat_id }]
    );
    let chat = settled(&screen, chat_id);
    screen.update(Event::ChatSettled { chat });
    let undo = screen.view(None).undo.expect("the usual undo");
    assert_eq!(undo.message, "Settled “b”");
}

#[test]
fn escape_and_releasing_outside_change_nothing() {
    let (mut screen, ids) = five(0);
    start(&mut screen, ids[0]);
    over(&mut screen, ids[4]);
    range(&mut screen, ChatRangeInput::Cancel);
    assert!(range(&mut screen, ChatRangeInput::Release).is_empty());

    start(&mut screen, ids[0]);
    over(&mut screen, ids[4]);
    range(&mut screen, ChatRangeInput::Leave);
    assert!(marked(&screen).is_empty());
    assert_eq!(label(&screen), "Release to cancel");
    // Back in, the range is there again.
    over(&mut screen, ids[1]);
    assert_eq!(marked(&screen), ["a", "b"]);
    range(&mut screen, ChatRangeInput::Leave);
    assert!(range(&mut screen, ChatRangeInput::Release).is_empty());
    assert!(screen.view(None).undo.is_none() && screen.view(None).range.is_none());
}

#[test]
fn the_range_stays_in_the_section_it_started_in() {
    let (mut screen, ids) = five(2);
    start(&mut screen, ids[0]);
    over(&mut screen, ids[4]);
    assert_eq!(marked(&screen), ["a", "b"], "only Pinned");
    start(&mut screen, ids[4]);
    over(&mut screen, ids[0]);
    assert_eq!(marked(&screen), ["c", "d", "e"]);
}

#[test]
fn settled_rows_reactivate_and_snoozed_rows_wake() {
    for kind in [ChatSectionKind::Settled, ChatSectionKind::Snoozed] {
        let parked: Vec<ChatListItem> = ["x", "y", "z"]
            .iter()
            .zip(0_i64..)
            .map(|(title, i)| {
                let mut row = item(title, NOW_ISH, false, false);
                if kind == ChatSectionKind::Settled {
                    row.chat.settled_at = Some(UnixMillis(NOW_ISH - i));
                } else {
                    row.chat.snoozed_at = Some(UnixMillis(NOW_ISH));
                    row.chat.snoozed_until = Some(UnixMillis(i64::MAX - 10 + i));
                }
                row
            })
            .collect();
        let ids: Vec<ChatId> = parked.iter().map(|row| row.chat.id).collect();
        let mut screen = screen();
        load(&mut screen, Vec::new(), None);
        let toggle = if kind == ChatSectionKind::Settled {
            Event::SettledToggled
        } else {
            Event::SnoozedToggled
        };
        let effects = screen.update(toggle);
        let [Effect::LoadChats { generation, .. }] = effects[..] else {
            panic!("{effects:?}");
        };
        let page = ot_client::Page {
            items: parked,
            next: None::<Cursor>,
        };
        let more = false;
        let (event, verb, action) = if kind == ChatSectionKind::Settled {
            (
                Event::SettledLoaded {
                    generation,
                    more,
                    page,
                },
                "Reactivate",
                ChatBulkAction::Unsettle,
            )
        } else {
            (
                Event::SnoozedLoaded {
                    generation,
                    more,
                    page,
                },
                "Wake",
                ChatBulkAction::Wake,
            )
        };
        screen.update(event);
        start(&mut screen, ids[0]);
        over(&mut screen, ids[2]);
        assert_eq!(label(&screen), format!("{verb} 3 threads"));
        let effects = range(&mut screen, ChatRangeInput::Release);
        assert!(
            matches!(&effects[..], [Effect::BulkChats { ids: sent, action: did, .. }] if *sent == ids && *did == action),
            "{effects:?}"
        );
    }
}

#[test]
fn one_undo_restores_what_changed_with_its_pin_and_leaves_the_refused_alone() {
    let (mut screen, ids) = five(3);
    // A selection elsewhere is not the range's: it stays.
    screen.update(Event::PickTapped {
        chat_id: ids[4],
        mode: super::super::PickMode::Toggle,
    });
    start(&mut screen, ids[0]);
    over(&mut screen, ids[2]);
    range(&mut screen, ChatRangeInput::Release);
    let changed: Vec<Chat> = ids[..2].iter().map(|id| settled(&screen, *id)).collect();
    // The live feed may bring a change before the answer does.
    screen.update(Event::Updated {
        chat: changed[0].clone(),
    });
    let effects = screen.update(Event::BulkDone {
        action: ChatBulkAction::Settle,
        result: ChatBulkResult {
            changed,
            failed: vec![ChatBulkFailure {
                id: ids[2],
                message: "no".to_owned(),
            }],
        },
    });
    assert!(
        !effects.iter().any(|e| matches!(e, Effect::Toast(_))),
        "the undo says it: {effects:?}"
    );
    let view = screen.view(None);
    assert_eq!(view.undo.expect("undo").message, "Settled 2 threads");
    assert!(view.banner.is_some_and(|b| b.starts_with("1 of 3")));
    assert_eq!(view.bulk.expect("still picked").count, 1);

    let effects = screen.update(Event::UndoTapped);
    let [Effect::RestoreChats { token, chats }] = &effects[..] else {
        panic!("{effects:?}");
    };
    let restore = |chat_id| ChatRestore {
        chat_id,
        steps: vec![RestoreStep::Pin],
    };
    assert_eq!(*chats, [restore(ids[0]), restore(ids[1])]);
    assert!(screen.view(None).undo.is_some_and(|undo| undo.restoring));
    assert!(screen.update(Event::UndoTapped).is_empty(), "sent once");

    // One of the two fails: it stays on offer, the other is back in Pinned.
    let mut back = settled(&screen_with(&ids), ids[0]);
    back.settled_at = None;
    back.pinned = true;
    let effects = screen.update(Event::BulkUndone {
        token: *token,
        result: ChatBulkResult {
            changed: vec![back],
            failed: vec![ChatBulkFailure {
                id: ids[1],
                message: "gone".to_owned(),
            }],
        },
    });
    assert!(
        effects
            .iter()
            .any(|e| matches!(e, Effect::Toast(t) if t.0.title == "1 of 2 threads not restored")),
        "{effects:?}"
    );
    let undo = screen.view(None).undo.expect("one left to restore");
    assert_eq!(
        (undo.message.as_str(), undo.restoring),
        ("Settled “b”", false)
    );
    assert!(screen.chat(ids[0]).is_some_and(|row| row.chat.pinned));
}

/// A list that holds `ids`, to copy a chat from.
fn screen_with(ids: &[ChatId]) -> ChatListScreen {
    let mut row = item("a", NOW_ISH, false, false);
    row.chat.id = ids[0];
    let mut screen = screen();
    load(&mut screen, vec![row], None);
    screen
}

#[test]
fn no_range_while_a_batch_is_on_its_way_and_offline_it_waits() {
    let (mut screen, ids) = five(0);
    start(&mut screen, ids[0]);
    over(&mut screen, ids[1]);
    range(&mut screen, ChatRangeInput::Release);
    start(&mut screen, ids[2]);
    assert!(screen.view(None).range.is_none(), "one batch at a time");

    let (mut screen, ids) = five(0);
    start(&mut screen, ids[0]);
    over(&mut screen, ids[1]);
    screen.set_online(false);
    let effects = range(&mut screen, ChatRangeInput::Release);
    assert!(matches!(
        &effects[..],
        [Effect::ChangeOfflineQueue(change), Effect::ExpireUndo { .. }] if change.put.len() == 2
    ));
}

#[test]
fn dragging_the_row_itself_still_pins_groups_and_settles() {
    let (mut screen, ids) = five(0);
    let chat_id = ids[0];
    let drop = |target| Event::ChatDropped { chat_id, target };
    assert_eq!(
        screen.update(drop(ChatDropTarget::Pinned)),
        [Effect::PinChat {
            chat_id,
            pinned: true
        }]
    );
    assert_eq!(
        screen.update(drop(ChatDropTarget::Settled)),
        [Effect::SettleChat { chat_id }]
    );
}
