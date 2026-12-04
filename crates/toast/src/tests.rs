use super::*;

const T0: Duration = Duration::ZERO;

fn secs(s: u64) -> Duration {
    Duration::from_secs(s)
}

fn ms(m: u64) -> Duration {
    Duration::from_millis(m)
}

fn info(title: &str) -> ToastSpec<u32> {
    ToastSpec::new(ToastTone::Info, title)
}

fn titles(q: &ToastQueue<u32>) -> Vec<String> {
    q.visible().map(|t| t.spec().title.clone()).collect()
}

#[test]
fn auto_durations_resolve() {
    let mut q = ToastQueue::<u32>::new();
    let e = q.push(ToastSpec::new(ToastTone::Error, "e"), T0);
    let w = q.push(ToastSpec::new(ToastTone::Warning, "w"), T0);
    let s = q.push(ToastSpec::new(ToastTone::Success, "s"), T0);
    assert_eq!(q.get(e).and_then(Toast::total), None);
    assert_eq!(q.get(w).and_then(Toast::total), Some(secs(6)));
    assert_eq!(q.get(s).and_then(Toast::total), Some(secs(4)));
    let i = q.push(info("i"), T0);
    assert_eq!(q.get(i).and_then(Toast::total), Some(secs(4)));
}

#[test]
fn explicit_durations() {
    let mut q = ToastQueue::<u32>::new();
    let sticky = q.push(info("a").with_duration(ToastDuration::Sticky), T0);
    let after = q.push(info("b").with_duration(ToastDuration::After(secs(9))), T0);
    assert_eq!(q.get(sticky).and_then(Toast::total), None);
    assert_eq!(q.get(after).and_then(Toast::total), Some(secs(9)));
    assert_eq!(q.next_deadline(sticky, T0), None);
    q.take_timers(T0);
    assert_eq!(q.next_deadline(after, T0), Some(secs(9)));
}

#[test]
fn newest_first_max_three_and_overflow() {
    let mut q = ToastQueue::new();
    for t in ["a", "b", "c", "d", "e"] {
        q.push(info(t), T0);
    }
    assert_eq!(titles(&q), ["e", "d", "c"]);
    assert_eq!(q.overflow(), 2);
}

#[test]
fn queued_toasts_have_no_timer_until_visible() {
    let mut q = ToastQueue::new();
    let a = q.push(info("a"), T0);
    q.push(info("b"), T0);
    q.push(info("c"), T0);
    let d = q.push(info("d"), T0);
    // `a` was pushed out of view: no deadline, full time kept.
    assert_eq!(q.next_deadline(a, T0), None);
    assert_eq!(q.remaining(a, secs(100)), Some(secs(4)));
    let timers = q.take_timers(T0);
    assert_eq!(timers.len(), 3);
    assert!(timers.iter().all(|t| t.id != a));
    // Dismissing a visible one promotes `a`, whose clock starts at the next take_timers.
    assert!(q.dismiss(d));
    assert_eq!(q.overflow(), 0);
    let promoted = q.take_timers(secs(2));
    assert_eq!(promoted.len(), 1);
    assert_eq!(promoted[0].id, a);
    assert_eq!(promoted[0].after, secs(4));
    assert_eq!(q.take_timers(secs(2)), []);
}

#[test]
fn expiring_a_visible_toast_promotes_a_queued_one() {
    let mut q = ToastQueue::new();
    let a = q.push(info("a"), T0);
    for t in ["b", "c", "d"] {
        q.push(info(t), secs(1));
    }
    let timers = q.take_timers(secs(1));
    let b = timers
        .iter()
        .find(|t| t.after == secs(4))
        .map(|t| (t.id, t.generation));
    let (b, g) = b.expect("b timer");
    assert!(q.expire(b, g, secs(5)));
    assert_eq!(q.overflow(), 0);
    assert!(q.get(a).is_some());
    let t = q.take_timers(secs(5));
    assert_eq!(t.len(), 1);
    assert_eq!(t[0].id, a);
    assert_eq!(t[0].after, secs(3), "paused with 3 s left when pushed out");
}

#[test]
fn keyed_push_replaces_visible_and_restarts() {
    let mut q = ToastQueue::new();
    let a = q.push(info("one").with_key("k"), T0);
    q.push(info("other"), T0);
    let t = q.take_timers(T0);
    let old_gen = t
        .iter()
        .find(|t| t.id == a)
        .map(|t| t.generation)
        .unwrap_or(0);
    let again = q.push(info("two").with_key("k").with_body("x"), secs(3));
    assert_eq!(again, a);
    assert_eq!(titles(&q), ["other", "two"], "position kept");
    assert_eq!(q.visible().count(), 2);
    assert_eq!(q.remaining(a, secs(3)), Some(secs(4)));
    assert!(q.generation(a).unwrap_or(0) > old_gen);
    assert!(!q.expire(a, old_gen, secs(4)), "old timer is stale");
    let t = q.take_timers(secs(3));
    assert_eq!(t[0].after, secs(4));
}

#[test]
fn keyed_push_replaces_queued() {
    let mut q = ToastQueue::new();
    let a = q.push(info("a").with_key("k"), T0);
    for t in ["b", "c", "d"] {
        q.push(info(t), T0);
    }
    assert_eq!(q.overflow(), 1);
    let again = q.push(info("a2").with_key("k"), T0);
    assert_eq!(again, a);
    assert_eq!(q.overflow(), 1, "no new entry");
    assert_eq!(q.get(a).map(|t| t.spec().title.as_str()), Some("a2"));
    assert_eq!(q.next_deadline(a, T0), None, "still queued, no timer");
}

#[test]
fn hover_stores_remaining_and_resume_restarts() {
    let mut q = ToastQueue::new();
    let a = q.push(info("a"), T0);
    let t = q.take_timers(T0)[0];
    q.set_hovered(a, true, secs(1));
    assert_eq!(q.remaining(a, secs(50)), Some(secs(3)));
    assert_eq!(q.next_deadline(a, secs(50)), None);
    assert!(
        !q.expire(a, t.generation, secs(50)),
        "timer is stale once paused"
    );
    assert!(q.get(a).is_some_and(Toast::is_hovered));
    q.set_hovered(a, false, secs(10));
    let t2 = q.take_timers(secs(10));
    assert_eq!(t2.len(), 1);
    assert_eq!(t2[0].after, secs(3));
    assert!(t2[0].generation > t.generation);
    assert!(!q.expire(a, t2[0].generation, secs(12)), "early");
    assert!(q.expire(a, t2[0].generation, secs(13)));
}

#[test]
fn stale_generation_is_a_noop() {
    let mut q = ToastQueue::new();
    let a = q.push(info("a"), T0);
    let t = q.take_timers(T0)[0];
    q.set_hovered(a, true, ms(100));
    q.set_hovered(a, false, ms(200));
    assert!(!q.expire(a, t.generation, secs(10)));
    assert!(q.get(a).is_some());
    assert!(!q.expire(ToastId(999), 1, secs(10)));
}

#[test]
fn pause_in_the_last_millisecond() {
    let mut q = ToastQueue::new();
    let a = q.push(info("a"), T0);
    let t = q.take_timers(T0)[0];
    q.set_hovered(a, true, ms(3999));
    assert_eq!(q.remaining(a, secs(60)), Some(ms(1)));
    assert!(!q.expire(a, t.generation, secs(4)));
    q.set_hovered(a, false, secs(60));
    let t2 = q.take_timers(secs(60));
    assert_eq!(t2[0].after, ms(1));
    assert!(q.expire(a, t2[0].generation, secs(60) + ms(1)));
    assert_eq!(q.visible().count(), 0);
}

#[test]
fn dismiss_a_queued_toast() {
    let mut q = ToastQueue::new();
    let a = q.push(info("a"), T0);
    for t in ["b", "c", "d"] {
        q.push(info(t), T0);
    }
    assert_eq!(q.overflow(), 1);
    assert!(q.dismiss(a));
    assert_eq!(q.overflow(), 0);
    assert_eq!(titles(&q), ["d", "c", "b"]);
    assert!(!q.dismiss(a), "already gone");
}

#[test]
fn hovering_a_queued_toast_is_ignored() {
    let mut q = ToastQueue::new();
    let a = q.push(info("a"), T0);
    let mut last = a;
    for t in ["b", "c", "d"] {
        last = q.push(info(t), T0);
    }
    q.set_hovered(a, true, T0);
    assert!(!q.get(a).is_some_and(Toast::is_hovered));
    q.dismiss(last);
    assert!(q.take_timers(secs(1)).iter().any(|t| t.id == a));
}

#[test]
fn an_early_expire_rearms_with_the_time_left() {
    let mut q = ToastQueue::new();
    let a = q.push(info("a"), T0);
    let first = q.take_timers(T0);
    assert_eq!(first[0].after, secs(4));
    assert!(!q.expire(a, first[0].generation, ms(3_995)));
    assert!(q.get(a).is_some(), "still there");
    let again = q.take_timers(ms(3_995));
    assert_eq!(again.len(), 1);
    assert_eq!(again[0].id, a);
    assert_eq!(again[0].generation, first[0].generation);
    assert_eq!(again[0].after, ms(5));
    assert!(q.take_timers(ms(3_995)).is_empty(), "handed out once");
    assert!(q.expire(a, again[0].generation, secs(4)));
}

#[test]
fn a_hovered_toast_pushed_out_of_view_runs_again_when_promoted() {
    let mut q = ToastQueue::new();
    let a = q.push(info("a"), T0);
    q.take_timers(T0);
    q.set_hovered(a, true, secs(1));
    let mut newest = a;
    for t in ["b", "c", "d"] {
        newest = q.push(info(t), secs(1));
    }
    assert!(!q.get(a).is_some_and(Toast::is_hovered), "hover cleared");
    assert_eq!(q.remaining(a, secs(2)), Some(secs(3)), "time kept");
    q.dismiss(newest);
    let timers = q.take_timers(secs(2));
    let timer = timers.iter().find(|t| t.id == a);
    assert_eq!(timer.map(|t| t.after), Some(secs(3)));
}

#[test]
fn sticky_toast_never_expires() {
    let mut q = ToastQueue::<u32>::new();
    let e = q.push(ToastSpec::new(ToastTone::Error, "boom"), T0);
    assert!(q.take_timers(T0).is_empty());
    assert_eq!(q.remaining(e, secs(1000)), None);
    assert!(!q.expire(e, q.generation(e).unwrap_or(0), secs(1000)));
    assert!(q.dismiss(e));
}

#[test]
fn actions_are_capped_at_two_and_looked_up_by_index() {
    let mut q = ToastQueue::new();
    let spec = info("a")
        .with_action("Open", 10, true)
        .with_action("Retry", 20, false)
        .with_action("Third", 30, false);
    let a = q.push(spec, T0);
    assert_eq!(q.get(a).map(|t| t.spec().actions.len()), Some(2));
    let open = q.action(a, ToastActionId(0));
    assert_eq!(open.map(|x| (x.action, x.dismiss_on_run)), Some((10, true)));
    assert_eq!(
        q.action(a, ToastActionId(1)).map(|x| x.label.as_str()),
        Some("Retry")
    );
    assert!(q.action(a, ToastActionId(2)).is_none());
    assert!(q.action(ToastId(99), ToastActionId(0)).is_none());
}

#[test]
fn take_timers_hands_out_each_timer_once() {
    let mut q = ToastQueue::new();
    q.push(info("a"), T0);
    assert_eq!(q.take_timers(T0).len(), 1);
    assert!(q.take_timers(ms(10)).is_empty());
}

#[test]
fn remaining_counts_down_for_a_progress_bar() {
    let mut q = ToastQueue::new();
    let a = q.push(info("a"), T0);
    q.take_timers(T0);
    assert_eq!(q.remaining(a, secs(1)), Some(secs(3)));
    assert_eq!(q.next_deadline(a, secs(1)), Some(secs(3)));
    assert_eq!(q.remaining(a, secs(9)), Some(Duration::ZERO));
}

#[test]
fn demoted_toast_pauses_with_time_kept() {
    let mut q = ToastQueue::new();
    let a = q.push(info("a"), T0);
    q.take_timers(T0);
    for t in ["b", "c", "d"] {
        q.push(info(t), secs(1));
    }
    assert_eq!(q.next_deadline(a, secs(1)), None);
    assert_eq!(q.remaining(a, secs(30)), Some(secs(3)));
}
