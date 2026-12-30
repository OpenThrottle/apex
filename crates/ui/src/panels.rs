//! Panel animations (plan 01a2c5ba decision 15): the sidebar, the details column, the split's beside
//! pane and the terminal panel slide open and closed over `--ot-panel-ms`, 0 by default.
//!
//! [`use_panel`] holds what the page must still draw: a panel that closes stays, `inert`, until its
//! slide is over, and one that opens again before that turns round. It says so with `data-panel` (the
//! edge it slides to) and `data-panel-state`; [`SCRIPT`] hears both and moves the panel by a negative
//! margin, so the panel keeps its size, the page beside it takes the room, and a terminal in it is
//! never laid out at a size in between. At 0 ms, and under reduced motion, every change is one step and
//! the script does nothing.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use dioxus::prelude::*;
use ot_app_core::{AppearancePrefs, PANEL_MS_MAX};

use crate::appearance::update;
use crate::settings_rows::{PlainRow, SettingsSection};

/// How much longer a closing panel is kept than its slide takes: the page starts it a moment after the
/// view was drawn. The page itself hides the panel when the slide ends.
const SLACK_MS: u64 = 100;

/// Slides the panels, once per page. While one moves the root has `data-panels-moving`, and
/// `ot-panels-settled` is sent on the window when the last one stops: a terminal is fitted then.
/// `data-panel-gone` hides a closed panel until the view takes it away.
const SCRIPT: &str = r"
if (!window.otPanels) {
  window.otPanels = true;
  const root = document.documentElement;
  const moving = new Map();
  const synced = new WeakMap();
  const settle = (el) => {
    moving.delete(el);
    if (moving.size || !root.hasAttribute('data-panels-moving')) return;
    root.removeAttribute('data-panels-moving');
    window.dispatchEvent(new Event('ot-panels-settled'));
  };
  const stop = (el) => { moving.get(el).animation.cancel(); settle(el); };
  const finish = (el) => {
    if (!moving.has(el)) return;
    if (moving.get(el).leaving) el.setAttribute('data-panel-gone', '');
    stop(el);
  };
  const margins = { left: 'marginLeft', right: 'marginRight', bottom: 'marginBottom' };
  // The panel in its place and out of it, its size held in both.
  const frames = (el) => {
    const side = el.dataset.panel;
    const now = getComputedStyle(el);
    // The narrow window's terminal lies over the page: nothing makes room for it.
    if (now.position === 'fixed') return [{ transform: 'none' }, { transform: 'translateY(100%)' }];
    const box = el.getBoundingClientRect();
    const size = side === 'bottom' ? box.height : box.width;
    const flex = `0 0 ${size}px`;
    const margin = margins[side];
    return [{ flex, [margin]: now[margin] },
      { flex, [margin]: `calc(${-size}px + var(--panel-rest, 0px))` }];
  };
  const sync = (el) => {
    const state = el.getAttribute('data-panel-state');
    if (synced.get(el) === state) return;
    synced.set(el, state);
    const leaving = state === 'leaving';
    if (!leaving) el.removeAttribute('data-panel-gone');
    const running = moving.get(el);
    if (!leaving && state !== 'entering') {
      if (running) stop(el);
      return;
    }
    if (running) {
      if (running.leaving !== leaving) { running.leaving = leaving; running.animation.reverse(); }
      return;
    }
    const duration = parseFloat(getComputedStyle(root).getPropertyValue('--ot-panel-ms')) || 0;
    // Not on screen: the sidebar Settings' own stands in for.
    if (!el.getClientRects().length) return;
    if (!duration) {
      if (leaving) el.setAttribute('data-panel-gone', '');
      return;
    }
    const [shown, hidden] = frames(el);
    const animation = el.animate(leaving ? [shown, hidden] : [hidden, shown],
      { duration, easing: 'ease-out', fill: 'both' });
    animation.onfinish = () => finish(el);
    moving.set(el, { animation, leaving });
    root.setAttribute('data-panels-moving', '');
  };
  // Runs before the page is painted, so a panel that opens is never seen in its place first.
  new MutationObserver((records) => {
    let added = false;
    for (const record of records) {
      if (record.type === 'attributes') sync(record.target);
      else added ||= record.addedNodes.length > 0;
    }
    if (added) document.querySelectorAll('[data-panel-state=entering]').forEach(sync);
    for (const el of [...moving.keys()]) if (!el.isConnected) stop(el);
  }).observe(document.body, { subtree: true, childList: true, attributes: true,
    attributeFilter: ['data-panel-state'] });
}
";

const REDUCED_MOTION_LISTENER: &str = r"
const reduced = window.matchMedia('(prefers-reduced-motion: reduce)');
reduced.addEventListener('change', () => dioxus.send(reduced.matches));
dioxus.send(reduced.matches);
await new Promise(() => {});
";

/// How long the panels slide, for the views that keep one while it closes.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct PanelMotion {
    /// The setting, or 0 while the system asks for reduced motion.
    ms: Memo<u32>,
    /// The system asks for reduced motion.
    pub(crate) reduced: Signal<bool>,
}

/// Provides [`PanelMotion`], and puts the script in the page once a panel can move.
pub(crate) fn use_panel_motion(appearance: Signal<AppearancePrefs>) {
    let mut reduced = use_signal(|| false);
    use_future(move || async move {
        let mut listener = document::eval(REDUCED_MOTION_LISTENER);
        while let Ok(now) = listener.recv::<bool>().await {
            reduced.set(now);
        }
    });
    let ms = use_memo(move || {
        if reduced() {
            0
        } else {
            u32::from(appearance.read().panel_ms)
        }
    });
    use_effect(move || {
        if ms() > 0 {
            document::eval(SCRIPT);
        }
    });
    use_context_provider(|| PanelMotion { ms, reduced });
}

/// How long a panel slides now; asked when one opens or closes, not followed.
pub(crate) fn use_panel_ms() -> u32 {
    let motion = use_hook(try_consume_context::<PanelMotion>);
    motion.map_or(0, |motion| *motion.ms.peek())
}

/// Where a panel is between closed and open.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Phase {
    #[default]
    Closed,
    Entering,
    Open,
    /// Closed for the app, still on the page.
    Leaving,
}

impl Phase {
    pub(crate) fn at_rest(open: bool) -> Self {
        if open { Self::Open } else { Self::Closed }
    }

    /// Whether the page draws the panel.
    pub(crate) fn drawn(self) -> bool {
        self != Self::Closed
    }

    pub(crate) fn moving(self) -> bool {
        matches!(self, Self::Entering | Self::Leaving)
    }

    /// `data-panel-state`.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::Entering => "entering",
            Self::Open => "open",
            Self::Leaving => "leaving",
        }
    }

    /// The `inert` attribute: a panel that closes takes no focus and is not read out from the start.
    pub(crate) fn inert(self) -> Option<&'static str> {
        (self == Self::Leaving).then_some("true")
    }
}

#[derive(Debug, Default)]
struct Presence {
    /// What the panel belongs to, once drawn: another one's panel is not this one opening.
    key: Option<String>,
    phase: Phase,
    /// Counts the changes, so the end of a slide that was turned round is ignored.
    turn: u64,
}

impl Presence {
    fn update(&mut self, open: bool, key: &str, ms: u32) {
        let same = self.key.as_deref() == Some(key);
        if !same {
            self.key = Some(key.to_owned());
        }
        let was_open = matches!(self.phase, Phase::Entering | Phase::Open);
        if same && was_open == open {
            return;
        }
        self.turn += 1;
        self.phase = match (same && ms > 0, open) {
            (true, true) => Phase::Entering,
            (true, false) => Phase::Leaving,
            (false, open) => Phase::at_rest(open),
        };
    }

    /// The slide that began at `turn` is over; false when it was not the last one.
    fn settle(&mut self, turn: u64) -> bool {
        if turn != self.turn || !self.phase.moving() {
            return false;
        }
        self.phase = Phase::at_rest(self.phase == Phase::Entering);
        true
    }
}

/// Calls `settle` with `turn` once a slide that began in this render is over, and draws the component
/// again when it answers true.
pub(crate) fn use_settle(
    turn: u64,
    moving: bool,
    ms: u32,
    settle: impl Fn(u64) -> bool + Clone + 'static,
) {
    let mut settled = use_signal(|| 0_u64);
    let _ = settled();
    use_effect(use_reactive!(|(turn, moving, ms)| {
        if !moving {
            return;
        }
        let settle = settle.clone();
        spawn(async move {
            tokio::time::sleep(Duration::from_millis(u64::from(ms) + SLACK_MS)).await;
            if settle(turn) {
                settled += 1;
            }
        });
    }));
}

/// The phase of a panel the app says is `open`. It is at rest at once when it cannot slide
/// (`can_slide`), when the setting is 0 and when it belongs to something else than before (`key`).
pub(crate) fn use_panel(open: bool, key: &str, can_slide: bool) -> Phase {
    let presence = use_hook(|| Rc::new(RefCell::new(Presence::default())));
    let set_ms = use_panel_ms();
    let ms = if can_slide { set_ms } else { 0 };
    let (phase, turn) = {
        let mut presence = presence.borrow_mut();
        presence.update(open, key, ms);
        (presence.phase, presence.turn)
    };
    use_settle(turn, phase.moving(), ms, move |turn| {
        presence.borrow_mut().settle(turn)
    });
    phase
}

/// Settings › Appearance › Motion: the slider, and why it does nothing while the system asks for
/// reduced motion.
#[component]
pub(crate) fn MotionSection(appearance: Signal<AppearancePrefs>) -> Element {
    let motion: PanelMotion = use_context();
    let ms = appearance.read().panel_ms;
    let mut description =
        "How long the sidebar, details, split and terminal take to slide open and \
                           closed. At 0 they do not slide."
            .to_owned();
    if (motion.reduced)() {
        description.push_str(
            " Your system is set to reduce motion, so nothing slides, whatever you choose here.",
        );
    }
    rsx! {
        SettingsSection { title: "Motion".to_owned(),
            PlainRow {
                id: "ap-panels",
                label: "Panel animations".to_owned(),
                description,
                reset_label: (ms > 0).then(|| "Reset".to_owned()),
                onreset: move |()| update(appearance, |p| p.with_panel_ms(0)),
                input {
                    id: "ap-panels-range",
                    r#type: "range",
                    class: "theme-image-overlay",
                    min: "0",
                    max: "{PANEL_MS_MAX}",
                    step: "20",
                    value: "{ms}",
                    aria_labelledby: "ap-panels-title",
                    aria_describedby: "ap-panels-desc",
                    aria_valuetext: "{ms} milliseconds",
                    oninput: move |event| {
                        if let Ok(ms) = event.value().parse() {
                            update(appearance, |p| p.with_panel_ms(ms));
                        }
                    },
                }
                span { class: "ap-panels-ms", aria_hidden: "true", "{ms} ms" }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn presence(open: bool) -> Presence {
        let mut presence = Presence::default();
        presence.update(open, "a", 200);
        presence
    }

    #[test]
    fn at_zero_a_panel_is_only_ever_open_or_closed() {
        let mut panel = presence(false);
        for open in [true, false, true, true, false] {
            panel.update(open, "a", 0);
            assert_eq!(panel.phase, Phase::at_rest(open));
        }
    }

    #[test]
    fn what_is_there_at_first_or_belongs_to_another_does_not_slide() {
        assert_eq!(presence(true).phase, Phase::Open);
        let mut panel = presence(true);
        panel.update(false, "b", 200);
        assert_eq!(panel.phase, Phase::Closed);
        panel.update(true, "c", 200);
        assert_eq!(panel.phase, Phase::Open);
    }

    #[test]
    fn a_closing_panel_is_drawn_and_inert_until_its_slide_is_over() {
        let mut panel = presence(true);
        panel.update(false, "a", 200);
        assert_eq!(panel.phase, Phase::Leaving);
        assert!(panel.phase.drawn() && panel.phase.inert().is_some());
        // Drawn again meanwhile, it is the same slide.
        let turn = panel.turn;
        panel.update(false, "a", 200);
        assert_eq!(panel.turn, turn);
        assert!(panel.settle(turn));
        assert!(!panel.phase.drawn());
    }

    #[test]
    fn a_quick_double_toggle_ends_open_and_the_first_slides_end_is_ignored() {
        let mut panel = presence(true);
        panel.update(false, "a", 200);
        let first = panel.turn;
        panel.update(true, "a", 200);
        assert_eq!(panel.phase, Phase::Entering);
        assert!(panel.phase.inert().is_none());
        assert!(!panel.settle(first));
        assert_eq!(panel.phase, Phase::Entering);
        assert!(panel.settle(panel.turn));
        assert_eq!(panel.phase, Phase::Open);
    }
}
