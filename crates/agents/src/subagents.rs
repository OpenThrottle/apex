//! Native subagents whose steps are not in the run's stream (plan 01a29b70).
//!
//! Some CLIs name the subagent they start in their stream (a thread id, a session id, a log
//! file) but keep its steps somewhere else: a file of its own or a command that exports it
//! (the survey in plan 01a29b70's `## Decisions`). A driver of one implements [`ChildSource`],
//! which reads what the CLI has recorded of a child so far, and its decoder keeps a
//! [`Children`] beside its own state: it names each child the stream reveals
//! ([`Children::want`]), and polls them as its stream goes on and once more before the run's
//! `Finished`. Each poll reports only the steps not reported before, so a source must return a
//! child's steps in order, each step whole and never changed once returned (a call and its
//! result together, or a result only once it has come).
//!
//! A child's record may name subagents of its own ([`ChildLog::children`]): each is read the same
//! way and reported under it, to any depth.
//!
//! A child is started only once its source can read it, so a CLI whose records are missing (a
//! moved home, an old version) shows no empty thread. A child whose end is never recorded stays
//! open, and the turn's end ends it.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use crate::driver::{AgentEvent, SubagentOutcome};

/// What a CLI has recorded of one child so far ([`ChildSource::read`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChildLog {
    /// A name for people, when the record has one (used when the stream had none).
    pub title: Option<String>,
    /// What it was asked to do, when the record says (used when the stream did not).
    pub prompt: Option<String>,
    /// Its steps so far, in order: text, thinking, tool calls and results only.
    pub steps: Vec<AgentEvent>,
    /// The subagents it started itself, in order.
    pub children: Vec<NestedChild>,
    /// How it ended, once it has.
    pub ended: Option<SubagentOutcome>,
}

/// A subagent that a child started, as the child's own record names it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NestedChild {
    /// The id its own record is read by.
    pub id: String,
    /// The child's call that started it.
    pub call_id: Option<String>,
    /// A name for people, when the record has one.
    pub title: Option<String>,
}

/// Where a CLI records its children's steps.
pub trait ChildSource: std::fmt::Debug + Send {
    /// What is recorded so far of child `id`; `None` while there is nothing to read.
    fn read(&mut self, id: &str) -> Option<ChildLog>;
}

/// How often a poll that is not forced reads the children.
const POLL_EVERY: Duration = Duration::from_millis(750);

#[derive(Debug)]
struct Child {
    /// The child that started it; `None` when the run itself did.
    parent: Option<String>,
    call_id: Option<String>,
    title: Option<String>,
    prompt: Option<String>,
    started: bool,
    /// Steps already reported.
    reported: usize,
    ended: bool,
}

/// The children of one run that a [`ChildSource`] reads ([`self`]).
#[derive(Debug, Default)]
pub struct Children {
    source: Option<Box<dyn ChildSource>>,
    /// The run's own id, which is no child's ([`Self::run_is`]).
    run: Option<String>,
    /// In the order the stream named them.
    order: Vec<String>,
    children: BTreeMap<String, Child>,
    last_poll: Option<Instant>,
    /// [`POLL_EVERY`] unless [`Self::every`] set it.
    interval: Option<Duration>,
}

impl Children {
    /// Children read from `source`; with `None`, every call does nothing.
    #[must_use]
    pub fn new(source: Option<Box<dyn ChildSource>>) -> Self {
        Self {
            source,
            ..Self::default()
        }
    }

    /// Poll no more often than `interval` when not forced: for a source that runs a command.
    #[must_use]
    pub fn every(mut self, interval: Duration) -> Self {
        self.interval = Some(interval);
        self
    }

    /// The run itself is thread `id`: a record that names it as a child is not believed.
    pub fn run_is(&mut self, id: &str) {
        self.run = Some(id.to_owned());
    }

    /// Whether children are reported at all.
    #[must_use]
    pub fn enabled(&self) -> bool {
        self.source.is_some()
    }

    /// Whether the stream named child `id`.
    #[must_use]
    pub fn knows(&self, id: &str) -> bool {
        self.children.contains_key(id)
    }

    /// Whether any child named so far has not ended.
    #[must_use]
    pub fn any_open(&self) -> bool {
        self.children.values().any(|c| !c.ended)
    }

    /// The stream named child `id`, started by the run's call `call_id`; `title` and `prompt`
    /// are what the stream said of it. A child named again keeps what it had, filling in only
    /// what it lacked.
    pub fn want(
        &mut self,
        id: &str,
        call_id: Option<String>,
        title: Option<String>,
        prompt: Option<String>,
    ) {
        if self.source.is_none() || id.is_empty() {
            return;
        }
        let clean = |text: Option<String>| text.filter(|t| !t.trim().is_empty());
        match self.children.get_mut(id) {
            Some(child) => {
                if child.call_id.is_none() {
                    child.call_id = call_id;
                }
                if child.title.is_none() {
                    child.title = clean(title);
                }
                if child.prompt.is_none() {
                    child.prompt = clean(prompt);
                }
            }
            None => {
                self.order.push(id.to_owned());
                self.children.insert(
                    id.to_owned(),
                    Child {
                        parent: None,
                        call_id,
                        title: clean(title),
                        prompt: clean(prompt),
                        started: false,
                        reported: 0,
                        ended: false,
                    },
                );
            }
        }
    }

    /// [`Self::poll`], at most every [`POLL_EVERY`]: for each line of a busy stream.
    pub fn poll_due(&mut self, events: &mut Vec<AgentEvent>) {
        let interval = self.interval.unwrap_or(POLL_EVERY);
        if self.last_poll.is_some_and(|at| at.elapsed() < interval) {
            return;
        }
        self.poll(events);
    }

    /// Read every open child and report what is new: its start the first time it can be read,
    /// its new steps, and its end once recorded.
    pub fn poll(&mut self, events: &mut Vec<AgentEvent>) {
        if self.source.is_none() {
            return;
        }
        if !self.children.values().any(|c| !c.ended) {
            return;
        }
        self.last_poll = Some(Instant::now());
        let mut visited = BTreeSet::new();
        for id in self.order.clone() {
            self.visit(&id, &mut visited, events);
        }
    }

    /// Read child `id`, unless this poll already did, and the children its record names: each
    /// right after the call that started it, and all before its own end.
    fn visit(&mut self, id: &str, visited: &mut BTreeSet<String>, events: &mut Vec<AgentEvent>) {
        if !visited.insert(id.to_owned()) {
            return;
        }
        let (Some(source), Some(child)) = (
            self.source.as_mut(),
            self.children.get_mut(id).filter(|c| !c.ended),
        ) else {
            return;
        };
        let Some(log) = source.read(id) else {
            return;
        };
        if !child.started {
            child.started = true;
            events.push(AgentEvent::SubagentStarted {
                id: id.to_owned(),
                parent: child.parent.clone(),
                call_id: child.call_id.clone(),
                title: child
                    .title
                    .clone()
                    .or(log.title)
                    .unwrap_or_else(|| "Subagent".to_owned()),
                prompt: child.prompt.clone().or(log.prompt),
            });
        }
        let reported = child.reported;
        child.reported = reported.max(log.steps.len());
        child.ended = log.ended.is_some();
        let nested = self.adopt(id, log.children);
        for step in log.steps.into_iter().skip(reported) {
            let call = match &step {
                AgentEvent::ToolCall { id, .. } => Some(id.clone()),
                _ => None,
            };
            events.push(AgentEvent::Subagent {
                id: id.to_owned(),
                event: Box::new(step),
            });
            if call.is_some() {
                for (_, child) in nested.iter().filter(|(started_by, _)| *started_by == call) {
                    self.visit(child, visited, events);
                }
            }
        }
        for (_, child) in &nested {
            self.visit(child, visited, events);
        }
        if let Some(outcome) = log.ended {
            events.push(AgentEvent::SubagentEnded {
                id: id.to_owned(),
                outcome,
            });
        }
    }

    /// Take the children that `parent`'s record names as its own, and give each with the call that
    /// started it. The run and any child already named keep their place, so a record naming its
    /// own thread or one above it adds nothing.
    fn adopt(&mut self, parent: &str, named: Vec<NestedChild>) -> Vec<(Option<String>, String)> {
        let mut own = Vec::new();
        for nested in named {
            if self.run.as_deref() == Some(nested.id.as_str()) {
                continue;
            }
            if !self.knows(&nested.id) {
                self.want(&nested.id, nested.call_id.clone(), nested.title, None);
                if let Some(child) = self.children.get_mut(&nested.id) {
                    child.parent = Some(parent.to_owned());
                }
            }
            if self
                .children
                .get(&nested.id)
                .is_some_and(|child| child.parent.as_deref() == Some(parent))
            {
                own.push((nested.call_id, nested.id));
            }
        }
        own
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A source whose records are set by the test.
    #[derive(Debug, Default)]
    struct Fake(BTreeMap<String, ChildLog>);

    impl ChildSource for Fake {
        fn read(&mut self, id: &str) -> Option<ChildLog> {
            self.0.get(id).cloned()
        }
    }

    fn text(t: &str) -> AgentEvent {
        AgentEvent::Text(t.to_owned())
    }

    #[test]
    fn a_child_starts_once_readable_and_reports_each_step_once() {
        let mut fake = Fake::default();
        fake.0.insert(
            "a".to_owned(),
            ChildLog {
                title: Some("from the record".to_owned()),
                steps: vec![text("one")],
                ..ChildLog::default()
            },
        );
        let mut children = Children::new(Some(Box::new(fake)));
        children.want("a", Some("call".to_owned()), None, Some("do a".to_owned()));
        children.want("b", None, Some("B".to_owned()), None);
        let mut events = Vec::new();
        children.poll(&mut events);
        children.poll(&mut events);
        assert_eq!(
            events,
            [
                AgentEvent::SubagentStarted {
                    id: "a".to_owned(),
                    parent: None,
                    call_id: Some("call".to_owned()),
                    title: "from the record".to_owned(),
                    prompt: Some("do a".to_owned()),
                },
                AgentEvent::Subagent {
                    id: "a".to_owned(),
                    event: Box::new(text("one")),
                },
            ]
        );
        assert!(children.any_open());
    }

    #[test]
    fn new_steps_and_the_end_follow_and_nothing_after_it() {
        #[derive(Debug)]
        struct Growing(u32);
        impl ChildSource for Growing {
            fn read(&mut self, _id: &str) -> Option<ChildLog> {
                self.0 += 1;
                let steps = (0..self.0).map(|n| text(&n.to_string())).collect();
                Some(ChildLog {
                    steps,
                    ended: (self.0 >= 2).then_some(SubagentOutcome::Completed),
                    ..ChildLog::default()
                })
            }
        }
        let mut children = Children::new(Some(Box::new(Growing(0))));
        children.want("a", None, None, None);
        let mut events = Vec::new();
        for _ in 0..4 {
            children.poll(&mut events);
        }
        let kinds: Vec<String> = events
            .iter()
            .map(|e| match e {
                AgentEvent::SubagentStarted { title, .. } => format!("start {title}"),
                AgentEvent::Subagent { event, .. } => match &**event {
                    AgentEvent::Text(t) => format!("text {t}"),
                    other => format!("{other:?}"),
                },
                AgentEvent::SubagentEnded { .. } => "end".to_owned(),
                other => format!("{other:?}"),
            })
            .collect();
        assert_eq!(kinds, ["start Subagent", "text 0", "text 1", "end"]);
        assert!(!children.any_open());
    }

    fn nested(id: &str, call: &str) -> NestedChild {
        NestedChild {
            id: id.to_owned(),
            call_id: Some(call.to_owned()),
            title: None,
        }
    }

    fn call(id: &str) -> AgentEvent {
        AgentEvent::ToolCall {
            id: id.to_owned(),
            name: "spawn_agent".to_owned(),
            input: serde_json::json!({}),
        }
    }

    /// Each event as `<subagent>: <what>`.
    fn brief(events: &[AgentEvent]) -> Vec<String> {
        events
            .iter()
            .map(|e| match e {
                AgentEvent::SubagentStarted {
                    id,
                    parent,
                    call_id,
                    ..
                } => format!("{id}: start under {parent:?} by {call_id:?}"),
                AgentEvent::Subagent { id, event } => match &**event {
                    AgentEvent::Text(t) => format!("{id}: text {t}"),
                    AgentEvent::ToolCall { id: call, .. } => format!("{id}: call {call}"),
                    other => format!("{id}: {other:?}"),
                },
                AgentEvent::SubagentEnded { id, .. } => format!("{id}: end"),
                other => format!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn a_child_a_childs_record_names_starts_under_it_at_any_depth() {
        let done = Some(SubagentOutcome::Completed);
        let log = |steps, children| ChildLog {
            steps,
            children,
            ended: done.clone(),
            ..ChildLog::default()
        };
        let fake = Fake(BTreeMap::from([
            (
                "a".to_owned(),
                log(vec![call("c1"), text("a done")], vec![nested("b", "c1")]),
            ),
            (
                "b".to_owned(),
                log(vec![call("c2"), text("b done")], vec![nested("c", "c2")]),
            ),
            ("c".to_owned(), log(vec![text("c done")], Vec::new())),
        ]));
        let mut children = Children::new(Some(Box::new(fake)));
        children.want("a", Some("item".to_owned()), None, None);
        let mut events = Vec::new();
        children.poll(&mut events);
        children.poll(&mut events);
        assert_eq!(
            brief(&events),
            [
                r#"a: start under None by Some("item")"#,
                "a: call c1",
                r#"b: start under Some("a") by Some("c1")"#,
                "b: call c2",
                r#"c: start under Some("b") by Some("c2")"#,
                "c: text c done",
                "c: end",
                "b: text b done",
                "b: end",
                "a: text a done",
                "a: end",
            ]
        );
        assert!(!children.any_open());
    }

    #[test]
    fn a_record_naming_its_own_thread_or_one_above_it_adds_no_child() {
        let log = |children| ChildLog {
            children,
            ..ChildLog::default()
        };
        let fake = Fake(BTreeMap::from([
            ("run".to_owned(), log(Vec::new())),
            (
                "a".to_owned(),
                log(vec![
                    nested("a", "x"),
                    nested("run", "x"),
                    nested("b", "c1"),
                ]),
            ),
            (
                "b".to_owned(),
                log(vec![nested("a", "x"), nested("b", "x")]),
            ),
        ]));
        let mut children = Children::new(Some(Box::new(fake)));
        children.run_is("run");
        children.want("a", None, None, None);
        let mut events = Vec::new();
        children.poll(&mut events);
        children.poll(&mut events);
        assert_eq!(
            brief(&events),
            [
                "a: start under None by None",
                r#"b: start under Some("a") by Some("c1")"#,
            ]
        );
    }

    #[test]
    fn without_a_source_nothing_is_reported() {
        let mut children = Children::new(None);
        children.want("a", None, None, None);
        let mut events = Vec::new();
        children.poll(&mut events);
        assert!(events.is_empty());
        assert!(!children.knows("a"));
    }
}
