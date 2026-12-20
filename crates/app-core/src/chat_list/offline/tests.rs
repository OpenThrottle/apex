use ot_client::domain::{ChatAttention, ChatBulkAction, ChatRowDetail};
use ot_client::{Cursor, Page};

use super::super::bulk::{BulkAction, PickMode};
use super::super::tests::{item, load, screen};
use super::super::{
    ChatDropTarget, ChatListView, ChatRangeInput, ChatRowView, ChatSectionKind, Event, RowAction,
};
use super::*;
use crate::common::Clock;
use crate::snooze::SnoozePreset;

const NOW: i64 = 1_800_000_000_000;

/// Three active threads, newest first, loaded, and then the daemon gone.
fn offline() -> (ChatListScreen, Vec<ChatId>) {
    let rows: Vec<ChatListItem> = [("a", 30), ("b", 20), ("c", 10)]
        .map(|(title, at)| item(title, at, false, false))
        .into();
    let ids = rows.iter().map(|row| row.chat.id).collect();
    let mut screen = screen();
    load(&mut screen, rows, None);
    screen.set_online(false);
    (screen, ids)
}

fn titles(view: &ChatListView, kind: ChatSectionKind) -> Vec<String> {
    view.sections
        .iter()
        .filter(|section| section.kind == kind)
        .flat_map(|section| &section.rows)
        .map(|row| row.title.clone())
        .collect()
}

/// The threads outside Settled and Snoozed.
fn active(screen: &ChatListScreen) -> Vec<String> {
    screen.rows.iter().map(|r| r.chat.title.clone()).collect()
}

fn row(screen: &ChatListScreen, id: ChatId) -> ChatRowView {
    screen
        .view(None)
        .sections
        .into_iter()
        .flat_map(|section| section.rows)
        .find(|row| row.id == id.to_string())
        .expect("a listed row")
}

fn act(screen: &mut ChatListScreen, chat_id: ChatId, action: RowAction) -> Vec<Effect> {
    screen.update(Event::ActionTapped { chat_id, action })
}

fn change(effects: &[Effect]) -> &QueueChange {
    effects
        .iter()
        .find_map(|effect| match effect {
            Effect::ChangeOfflineQueue(change) => Some(change),
            _ => None,
        })
        .expect("a queue change")
}

fn waiting(screen: &ChatListScreen) -> Vec<(String, RestAction)> {
    screen
        .queue
        .entries
        .iter()
        .map(|entry| (entry.title.clone(), entry.action))
        .collect()
}

/// Back online, the queue on its way: the token of the send.
fn reconnect(screen: &mut ChatListScreen) -> u64 {
    screen.set_online(true);
    match screen.send_queue()[..] {
        [Effect::SendOfflineQueue { token }] => token,
        ref other => panic!("one send, not {other:?}"),
    }
}

/// The daemon did the action waiting on `id`.
fn done(screen: &mut ChatListScreen, id: ChatId) {
    let entry = screen.queue.of(id).cloned().expect("a waiting action");
    let mut chat = entry.row.expect("its row").chat;
    entry.action.apply(&mut chat, UnixMillis(NOW + 5));
    sent(screen, id, entry.at, RestOutcome::Done(Box::new(chat)));
}

fn sent(screen: &mut ChatListScreen, chat_id: ChatId, at: UnixMillis, outcome: RestOutcome) {
    let effects = screen.update(Event::RestSent {
        chat_id,
        title: "a".to_owned(),
        at,
        outcome,
    });
    assert_eq!(effects, []);
}

#[test]
fn settling_offline_moves_the_row_at_once_marks_it_and_sends_nothing() {
    let (mut screen, ids) = offline();
    let effects = act(&mut screen, ids[0], RowAction::Settle);
    assert!(matches!(
        effects[..],
        [Effect::ChangeOfflineQueue(_), Effect::ExpireUndo { .. }]
    ));
    let put = &change(&effects).put[0];
    assert_eq!((put.chat_id, put.action), (ids[0], RestAction::Settle));
    assert_eq!(put.at, UnixMillis(NOW));
    let view = screen.view(None);
    assert_eq!(titles(&view, ChatSectionKind::Settled), ["a"]);
    assert_eq!(active(&screen), ["b", "c"]);
    assert_eq!(
        row(&screen, ids[0]).sync_label.as_deref(),
        Some("Will sync")
    );
    assert_eq!(row(&screen, ids[1]).sync_label, None);
    assert_eq!(view.undo.expect("an undo").message, "Settled “a”");
}

#[test]
fn offline_only_resting_actions_work() {
    let (mut screen, ids) = offline();
    let view = screen.view(None);
    assert!(view.can_rest && !view.can_write);
    let row = row(&screen, ids[0]);
    assert!(!row.can_rename && !row.can_pin && !row.can_delete);
    assert!(row.quick_action.expect("the quick button").enabled);
    let enabled: Vec<RowAction> = row
        .actions
        .iter()
        .filter(|action| action.enabled)
        .map(|action| action.id)
        .collect();
    assert_eq!(enabled, [RowAction::Settle, RowAction::Snooze]);
    for action in row.actions.iter().filter(|action| !action.enabled) {
        assert_eq!(act(&mut screen, ids[0], action.id), [], "{:?}", action.id);
    }
    for target in [
        ChatDropTarget::Pinned,
        ChatDropTarget::Group {
            group_id: ids[0].to_string(),
        },
        ChatDropTarget::Active,
    ] {
        let chat_id = ids[0];
        assert_eq!(screen.update(Event::ChatDropped { chat_id, target }), []);
    }

    // Once settled, a drop into a group still needs the daemon; Active and Snoozed do not.
    act(&mut screen, ids[0], RowAction::Settle);
    let drop = |screen: &mut ChatListScreen, target| {
        let chat_id = ids[0];
        screen.update(Event::ChatDropped { chat_id, target })
    };
    assert_eq!(drop(&mut screen, ChatDropTarget::Pinned), []);
    drop(&mut screen, ChatDropTarget::Active);
    assert_eq!(waiting(&screen), [("a".to_owned(), RestAction::Reactivate)]);
    drop(&mut screen, ChatDropTarget::Snoozed);
    assert!(screen.view(None).snooze.is_some());
}

#[test]
fn snooze_wake_and_the_shortcuts_work_offline() {
    let (mut screen, ids) = offline();
    screen.update(Event::SnoozeChosen {
        chat_id: Some(ids[1]),
        preset: SnoozePreset::InOneHour,
    });
    let until = Some(UnixMillis(NOW + 3_600_000));
    assert_eq!(
        waiting(&screen),
        [("b".to_owned(), RestAction::Snooze { until })]
    );
    let view = screen.view(None);
    assert_eq!(titles(&view, ChatSectionKind::Snoozed), ["b"]);
    act(&mut screen, ids[1], RowAction::Wake);
    // The daemon never heard of the snooze: the wake is all it is told.
    assert_eq!(waiting(&screen), [("b".to_owned(), RestAction::Wake)]);
    assert_eq!(active(&screen), ["a", "b", "c"]);

    let key = RowAction::Settle.shortcut();
    screen.update(Event::ShortcutPressed {
        key,
        selected: Some(ids[2]),
    });
    let view = screen.view(None);
    assert_eq!(titles(&view, ChatSectionKind::Settled), ["c"]);
}

#[test]
fn settling_then_reactivating_leaves_one_action_the_last() {
    let (mut screen, ids) = offline();
    act(&mut screen, ids[0], RowAction::Settle);
    act(&mut screen, ids[0], RowAction::Reactivate);
    assert_eq!(waiting(&screen), [("a".to_owned(), RestAction::Reactivate)]);
    // Its own time, though the clock has not moved.
    assert_eq!(screen.queue.entries[0].at, UnixMillis(NOW + 1));
    assert_eq!(active(&screen), ["a", "b", "c"]);
}

#[test]
fn the_action_sent_is_the_one_that_works_on_what_the_daemon_has() {
    let mut snoozed = item("a", 30, false, false);
    snoozed.chat.snoozed_at = Some(UnixMillis(5));
    let id = snoozed.chat.id;
    let mut screen = screen();
    screen.restore_queue(Vec::new());
    screen.knows(&snoozed.chat);
    // Settled from Snoozed, then brought back: for the daemon that is a wake.
    screen.rest(&[id], RestAction::Settle, false);
    screen.rest(&[id], RestAction::Reactivate, false);
    assert_eq!(waiting(&screen), [("a".to_owned(), RestAction::Wake)]);
}

#[test]
fn undo_offline_takes_the_action_back_or_puts_the_one_before_it_back() {
    let (mut screen, ids) = offline();
    let before = screen.view(None);
    act(&mut screen, ids[0], RowAction::Settle);
    let effects = screen.update(Event::UndoTapped);
    assert_eq!(effects.len(), 1);
    assert_eq!(
        change(&effects).removed,
        [(ids[0], UnixMillis(NOW))],
        "nothing is sent"
    );
    assert_eq!(screen.view(None), before);

    act(&mut screen, ids[0], RowAction::Settle);
    act(&mut screen, ids[0], RowAction::Reactivate);
    screen.update(Event::UndoTapped);
    assert_eq!(waiting(&screen), [("a".to_owned(), RestAction::Settle)]);
    let view = screen.view(None);
    assert_eq!(titles(&view, ChatSectionKind::Settled), ["a"]);
    assert!(view.undo.is_none());
}

#[test]
fn a_selection_and_a_dragged_range_queue_as_one_with_one_undo() {
    let (mut screen, ids) = offline();
    for (chat_id, mode) in [(ids[0], PickMode::Toggle), (ids[1], PickMode::Range)] {
        screen.update(Event::PickTapped { chat_id, mode });
    }
    let bulk = screen.view(None).bulk.expect("the bulk bar");
    assert!(bulk.can_rest && !bulk.can_act);
    assert_eq!(screen.update(Event::BulkTapped(BulkAction::Archive)), []);
    let effects = screen.update(Event::BulkTapped(BulkAction::Settle));
    assert_eq!(change(&effects).put.len(), 2);
    let view = screen.view(None);
    assert!(view.bulk.is_none());
    assert_eq!(view.undo.expect("an undo").message, "Settled 2 threads");
    screen.update(Event::UndoTapped);
    assert_eq!(waiting(&screen), []);

    let chat_id = |at: usize| ids[at].to_string();
    for input in [
        ChatRangeInput::Start {
            chat_id: chat_id(0),
        },
        ChatRangeInput::Over {
            chat_id: chat_id(2),
        },
        ChatRangeInput::Release,
    ] {
        screen.update(Event::Range(input));
    }
    assert_eq!(waiting(&screen).len(), 3);
    assert_eq!(active(&screen), [] as [String; 0]);
}

#[test]
fn what_waits_is_kept_over_a_restart() {
    let (mut screen, ids) = offline();
    act(&mut screen, ids[0], RowAction::Settle);
    let snapshot = screen.snapshot();
    // The cache keeps the thread as the daemon told it, so without the queue it is still listed.
    assert_eq!(snapshot.rows.len(), 3);
    let mut again = ChatListScreen::new(Clock::fixed(NOW));
    again.restore(snapshot);
    again.restore_queue(screen.queue.entries.clone());
    let view = again.view(None);
    assert_eq!(titles(&view, ChatSectionKind::Settled), ["a"]);
    assert_eq!(active(&again), ["b", "c"]);
    assert!(row(&again, ids[0]).sync_label.is_some());
}

#[test]
fn the_list_is_read_only_once_the_queue_is_sent() {
    let (mut screen, ids) = offline();
    act(&mut screen, ids[0], RowAction::Settle);
    let token = reconnect(&mut screen);
    assert_eq!(screen.update(Event::Refresh), []);
    // A live change from before the action arrives late: the row stays.
    let stale = screen.queue.entries[0].row.clone().expect("its row");
    let generation = screen.sub_generation;
    screen.update(Event::Changed {
        generation,
        item: stale,
    });
    assert_eq!(active(&screen), ["b", "c"]);
    done(&mut screen, ids[0]);
    assert_eq!(row(&screen, ids[0]).sync_label, None);
    assert_eq!(active(&screen), ["b", "c"]);
    let effects = screen.update(Event::QueueSent { token, lost: false });
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, Effect::SubscribeChatList { .. }))
    );
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, Effect::NewsToast(_)))
    );
    // Sent, its undo is the daemon's.
    assert_eq!(
        screen.update(Event::UndoTapped),
        [Effect::UnsettleChat { chat_id: ids[0] }]
    );
}

#[test]
fn a_page_read_while_an_action_waits_does_not_move_the_row_back() {
    let (mut screen, ids) = offline();
    act(&mut screen, ids[0], RowAction::Settle);
    screen.set_online(true);
    let rows = [("b", 20), ("c", 10)].map(|(title, at)| item(title, at, false, false));
    let mut items = vec![screen.queue.entries[0].row.clone().expect("its row")];
    items.extend(rows);
    screen.update(Event::Refresh);
    let generation = screen.generation;
    let next: Option<Cursor> = None;
    screen.update(Event::Loaded {
        generation,
        more: false,
        page: Page { items, next },
    });
    assert_eq!(active(&screen), ["b", "c"]);
    let view = screen.view(None);
    assert_eq!(titles(&view, ChatSectionKind::Settled), ["a"]);
}

#[test]
fn what_was_skipped_goes_back_and_is_named_in_one_toast() {
    let (mut screen, ids) = offline();
    for id in &ids {
        act(&mut screen, *id, RowAction::Settle);
    }
    let token = reconnect(&mut screen);
    let at = UnixMillis(NOW);
    for (id, title, reason) in [
        (ids[0], "a", SkipReason::MovedOn),
        (ids[1], "b", SkipReason::Deleted),
    ] {
        screen.update(Event::RestSent {
            chat_id: id,
            title: title.to_owned(),
            at,
            outcome: RestOutcome::Skipped(reason),
        });
    }
    done(&mut screen, ids[2]);
    assert_eq!(active(&screen), ["a"]);
    assert!(screen.chat(ids[1]).is_none());
    let effects = screen.update(Event::QueueSent { token, lost: false });
    let toasts: Vec<&Effect> = effects
        .iter()
        .filter(|effect| matches!(effect, Effect::NewsToast(_)))
        .collect();
    let expected = Effect::NewsToast(skipped_toast(&[
        ("a".to_owned(), SkipReason::MovedOn),
        ("b".to_owned(), SkipReason::Deleted),
    ]));
    assert_eq!(toasts, [&expected]);
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, Effect::LoadChats { .. }))
    );
}

#[test]
fn a_connection_lost_mid_send_keeps_the_rest_for_the_next() {
    let (mut screen, ids) = offline();
    act(&mut screen, ids[0], RowAction::Settle);
    act(&mut screen, ids[1], RowAction::Settle);
    let token = reconnect(&mut screen);
    done(&mut screen, ids[0]);
    screen.set_online(false);
    assert_eq!(screen.update(Event::QueueSent { token, lost: true }), []);
    assert_eq!(waiting(&screen), [("b".to_owned(), RestAction::Settle)]);
    let next = reconnect(&mut screen);
    assert_ne!(next, token);
    // The end of the old send says nothing about the new one.
    let late = Event::QueueSent { token, lost: false };
    assert_eq!(screen.update(late), []);
    assert_eq!(screen.update(Event::Refresh), []);
}

#[test]
fn acting_again_while_the_first_action_is_sent_goes_through_the_queue() {
    let (mut screen, ids) = offline();
    act(&mut screen, ids[0], RowAction::Settle);
    let token = reconnect(&mut screen);
    let first = screen.queue.entries[0].clone();
    let effects = act(&mut screen, ids[0], RowAction::Reactivate);
    assert_eq!(change(&effects).put.len(), 1);
    assert!(
        !effects
            .iter()
            .any(|effect| matches!(effect, Effect::UnsettleChat { .. }))
    );
    let mut chat = first.row.clone().expect("its row").chat;
    first.action.apply(&mut chat, UnixMillis(NOW + 5));
    let outcome = RestOutcome::Done(Box::new(chat));
    sent(&mut screen, ids[0], first.at, outcome);
    // The answer to the first does not move the row the second put back.
    assert_eq!(active(&screen), ["a", "b", "c"]);
    assert_eq!(waiting(&screen), [("a".to_owned(), RestAction::Reactivate)]);
    let effects = screen.update(Event::QueueSent { token, lost: false });
    assert!(matches!(effects[..], [Effect::SendOfflineQueue { .. }]));
}

#[test]
fn the_snoozed_count_follows_what_waits() {
    let (mut screen, ids) = offline();
    screen.state_counts = Some(ot_client::domain::ChatCounts {
        snoozed: 2,
        ..Default::default()
    });
    let count = |screen: &ChatListScreen| {
        let view = screen.view(None);
        let section = view
            .sections
            .iter()
            .find(|s| s.kind == ChatSectionKind::Snoozed);
        section.and_then(|section| section.total)
    };
    screen.update(Event::SnoozeChosen {
        chat_id: Some(ids[0]),
        preset: SnoozePreset::UntilWoken,
    });
    assert_eq!(count(&screen), Some(3));
    act(&mut screen, ids[0], RowAction::Wake);
    assert_eq!(count(&screen), Some(2));
}

#[test]
fn another_windows_change_shows_here_and_ends_this_ones_undo() {
    let (mut screen, ids) = offline();
    let (mut other, _) = offline();
    let mut told = screen.chat(ids[0]).cloned().expect("listed");
    told.attention = ChatAttention::Idle;
    told.detail = ChatRowDetail::default();
    other.upsert(told);
    let settled = act(&mut other, ids[0], RowAction::Settle);
    act(&mut screen, ids[0], RowAction::Snooze);
    screen.update(Event::SnoozeChosen {
        chat_id: Some(ids[0]),
        preset: SnoozePreset::UntilWoken,
    });
    assert!(screen.view(None).undo.is_some());
    let news = change(&settled).clone();
    assert_eq!(screen.update(Event::QueueChanged(news)), []);
    assert_eq!(waiting(&screen), [("a".to_owned(), RestAction::Settle)]);
    assert!(screen.view(None).undo.is_none());
    let taken = other.update(Event::UndoTapped);
    let news = change(&taken).clone();
    screen.update(Event::QueueChanged(news));
    assert_eq!(active(&screen), ["a", "b", "c"]);
}

#[test]
fn the_batch_actions_that_wait_are_the_four() {
    for action in [
        ChatBulkAction::Archive,
        ChatBulkAction::SetGroup,
        ChatBulkAction::MarkRead,
        ChatBulkAction::Delete,
    ] {
        assert_eq!(rest_action(action, None), None);
    }
}
