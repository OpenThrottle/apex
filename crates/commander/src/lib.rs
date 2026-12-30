//! The command palette's catalogue, fuzzy scoring and ranking (plan e563d222).
//!
//! Pure and synchronous: no I/O, no async, no UI framework. The caller (`ot-app-core`) maps its own
//! types into the inputs below, calls [`rank`], and renders the returned [`Group`]s.
//!
//! All spans are half-open ranges of `char` indices (not bytes), so a view can highlight them in
//! any string type after collecting the title's chars.

use std::collections::HashSet;

use nucleo_matcher::pattern::{AtomKind, CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

use ot_domain as _;

/// A stable command identifier, e.g. `open-plans`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CommandId(pub String);

/// The section a command is listed under when the query is empty.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Section {
    /// The pinned projects: before everything else, recents included (plan 01a2bf4f).
    PinnedProjects,
    Navigate,
    Plan,
    Run,
    Chat,
    /// The current repository's saved commands (plan 69db36ec).
    Actions,
    Settings,
    View,
    /// Report a bug, request a feature.
    Help,
    /// The projects that are not pinned: last, since there can be many.
    Projects,
}

impl Section {
    /// Every section, in display order.
    pub const ALL: [Section; 10] = [
        Section::PinnedProjects,
        Section::Navigate,
        Section::Plan,
        Section::Run,
        Section::Chat,
        Section::Actions,
        Section::Settings,
        Section::View,
        Section::Help,
        Section::Projects,
    ];

    /// The heading shown for the section.
    #[must_use]
    pub fn title(&self) -> &'static str {
        match self {
            Section::PinnedProjects => "Pinned projects",
            Section::Navigate => "Go to",
            Section::Plan => "Plan",
            Section::Run => "Run",
            Section::Chat => "Thread",
            Section::Actions => "Actions",
            Section::Settings => "Settings",
            Section::View => "View",
            Section::Help => "Help",
            Section::Projects => "Projects",
        }
    }
}

/// A shortcut shown as a hint, e.g. `⌘1`. Display only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shortcut(pub String);

/// One entry of the command catalogue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    pub id: CommandId,
    pub title: String,
    pub keywords: Vec<String>,
    /// Said under the title, such as whose action it is. Not matched.
    pub note: Option<String>,
    pub section: Section,
    pub shortcut: Option<Shortcut>,
    /// `Err(reason)` means the command is listed but cannot run.
    pub enabled: Result<(), String>,
}

/// A highlight: a half-open `char` range into the row's title (commands, search) or into the id
/// (id hits).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

/// The kind of entity an id or search hit points at.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EntityKind {
    Plan,
    Task,
    Note,
    Chat,
    /// A project's context item.
    Context,
}

impl EntityKind {
    fn prefix(self) -> &'static str {
        match self {
            EntityKind::Plan => "plan",
            EntityKind::Task => "task",
            EntityKind::Note => "note",
            EntityKind::Chat => "chat",
            EntityKind::Context => "context",
        }
    }
}

/// A plan or task whose id matched the query (from the daemon's `id.resolve`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdHit {
    pub kind: EntityKind,
    pub id: String,
    /// The task's plan, which opening a task needs; `None` for a plan.
    pub plan_id: Option<String>,
    pub title: String,
    pub subtitle: Option<String>,
    pub status: Option<String>,
    /// The matched range in the dashed id.
    pub matched: Span,
    /// A full-id match.
    pub exact: bool,
}

/// A search result (from `search.query`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHit {
    pub kind: EntityKind,
    pub id: String,
    pub plan_id: Option<String>,
    /// The context item's project, which opening it needs.
    pub project_id: Option<String>,
    pub title: String,
    pub snippet: Option<String>,
}

/// What a recent entry refers to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecentKind {
    Plan,
    Task,
    /// `key` is the [`CommandId`] string.
    Command,
}

/// A recently opened plan or task, or a recently run command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recent {
    pub kind: RecentKind,
    pub key: String,
    /// The task's plan, which opening a task needs; `None` otherwise.
    pub plan_id: Option<String>,
    pub title: String,
    pub subtitle: Option<String>,
}

/// What activating a row does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowTarget {
    Command(CommandId),
    /// `plan_id` is set for tasks when known, `project_id` for context items.
    Entity {
        kind: EntityKind,
        id: String,
        plan_id: Option<String>,
        project_id: Option<String>,
    },
    SearchFallback {
        query: String,
    },
}

/// One row of the palette.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// Unique within a result: `cmd:<id>`, `plan:<id>`, `task:<id>`, `note:<id>`, `search:<id>`,
    /// `recent:<kind>:<key>` or `fallback`.
    pub key: String,
    pub target: RowTarget,
    pub title: String,
    pub subtitle: Option<String>,
    pub status: Option<String>,
    pub shortcut: Option<Shortcut>,
    /// Matched chars in the title.
    pub title_spans: Vec<Span>,
    /// Matched chars in the id, for id hits.
    pub id_span: Option<Span>,
    pub enabled: Result<(), String>,
}

/// Which group a [`Group`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupKind {
    Recent,
    ExactId,
    Commands,
    Ids,
    Search,
    MoreCommands,
    Fallback,
    AllCommands(Section),
}

/// A titled run of rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub kind: GroupKind,
    pub title: String,
    pub rows: Vec<Row>,
}

/// Everything [`rank`] needs.
#[derive(Clone, Copy, Debug)]
pub struct Input<'a> {
    pub query: &'a str,
    pub commands: &'a [Command],
    pub id_hits: &'a [IdHit],
    pub search_hits: &'a [SearchHit],
    pub recents: &'a [Recent],
}

fn make_pattern(query: &str) -> Pattern {
    Pattern::new(
        query,
        CaseMatching::Ignore,
        Normalization::Smart,
        AtomKind::Fuzzy,
    )
}

/// Merge sorted char indices into half-open ranges.
fn spans_from(mut indices: Vec<u32>) -> Vec<Span> {
    indices.sort_unstable();
    indices.dedup();
    let mut spans: Vec<Span> = Vec::new();
    for i in indices {
        match spans.last_mut() {
            Some(last) if last.end == i => last.end = i + 1,
            _ => spans.push(Span {
                start: i,
                end: i + 1,
            }),
        }
    }
    spans
}

fn score_with(matcher: &mut Matcher, pattern: &Pattern, text: &str) -> Option<(u32, Vec<Span>)> {
    let mut buf = Vec::new();
    let haystack = Utf32Str::new(text, &mut buf);
    let mut indices = Vec::new();
    let score = pattern.indices(haystack, matcher, &mut indices)?;
    Some((score, spans_from(indices)))
}

/// Fuzzy-match `query` against `text`, case-insensitively. Whitespace-separated words of the query
/// must all match. Returns the score (higher is better) and the matched char ranges in `text`, or
/// `None` when it does not match or the query is blank.
#[must_use]
pub fn score(query: &str, text: &str) -> Option<(u32, Vec<Span>)> {
    let query = query.trim();
    if query.is_empty() {
        return None;
    }
    let mut matcher = Matcher::new(Config::DEFAULT);
    score_with(&mut matcher, &make_pattern(query), text)
}

/// Is `query` a strong match for `text`? Strong means the lower-cased text contains the whole
/// lower-cased query as a substring, or every whitespace-separated query word is a prefix of a
/// distinct word of the text. Anything that only matches as a scattered subsequence is weak.
fn is_strong(query_lower: &str, text: &str) -> bool {
    let text_lower = text.to_lowercase();
    if text_lower.contains(query_lower) {
        return true;
    }
    let mut words: Vec<&str> = text_lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    query_lower
        .split_whitespace()
        .all(|q| match words.iter().position(|w| w.starts_with(q)) {
            Some(i) => {
                words.swap_remove(i);
                true
            }
            None => false,
        })
}

/// Added to a strong match's score so it sorts above any weak one.
const STRONG_BONUS: u32 = 10_000;

struct CommandMatch {
    score: u32,
    strong: bool,
    title_spans: Vec<Span>,
}

fn match_command(
    matcher: &mut Matcher,
    pattern: &Pattern,
    query_lower: &str,
    command: &Command,
) -> Option<CommandMatch> {
    let mut best: Option<(u32, bool)> = None;
    let mut consider = |score: u32, strong: bool| {
        let total = score + if strong { STRONG_BONUS } else { 0 };
        if best.is_none_or(|(b, _)| total > b) {
            best = Some((total, strong));
        }
    };
    let mut title_spans = Vec::new();
    if let Some((s, spans)) = score_with(matcher, pattern, &command.title) {
        title_spans = spans;
        consider(s, is_strong(query_lower, &command.title));
    }
    for keyword in &command.keywords {
        if let Some((s, _)) = score_with(matcher, pattern, keyword) {
            consider(s, is_strong(query_lower, keyword));
        }
    }
    best.map(|(score, strong)| CommandMatch {
        score,
        strong,
        title_spans,
    })
}

fn command_row(command: &Command, title_spans: Vec<Span>) -> Row {
    Row {
        key: format!("cmd:{}", command.id.0),
        target: RowTarget::Command(command.id.clone()),
        title: command.title.clone(),
        subtitle: command.note.clone(),
        status: None,
        shortcut: command.shortcut.clone(),
        title_spans,
        id_span: None,
        enabled: command.enabled.clone(),
    }
}

fn id_row(hit: &IdHit) -> Row {
    Row {
        key: format!("{}:{}", hit.kind.prefix(), hit.id),
        target: RowTarget::Entity {
            kind: hit.kind,
            id: hit.id.clone(),
            plan_id: hit.plan_id.clone(),
            project_id: None,
        },
        title: hit.title.clone(),
        subtitle: hit.subtitle.clone(),
        status: hit.status.clone(),
        shortcut: None,
        title_spans: Vec::new(),
        id_span: Some(hit.matched),
        enabled: Ok(()),
    }
}

fn recent_row(recent: &Recent) -> Option<Row> {
    let (kind, tag) = match recent.kind {
        RecentKind::Plan => (EntityKind::Plan, "plan"),
        RecentKind::Task => (EntityKind::Task, "task"),
        RecentKind::Command => return None,
    };
    Some(Row {
        key: format!("recent:{tag}:{}", recent.key),
        target: RowTarget::Entity {
            kind,
            id: recent.key.clone(),
            plan_id: recent.plan_id.clone(),
            project_id: None,
        },
        title: recent.title.clone(),
        subtitle: recent.subtitle.clone(),
        status: None,
        shortcut: None,
        title_spans: Vec::new(),
        id_span: None,
        enabled: Ok(()),
    })
}

fn empty_query_groups(input: &Input<'_>) -> Vec<Group> {
    let section_group = |section: Section| {
        let rows: Vec<Row> = input
            .commands
            .iter()
            .filter(|c| c.section == section)
            .map(|c| command_row(c, Vec::new()))
            .collect();
        (!rows.is_empty()).then(|| Group {
            kind: GroupKind::AllCommands(section),
            title: section.title().into(),
            rows,
        })
    };
    // The pinned projects lead; one opened lately is not repeated under Recent.
    let mut groups: Vec<Group> = section_group(Section::PinnedProjects).into_iter().collect();
    let recent_rows: Vec<Row> = input
        .recents
        .iter()
        .filter_map(|r| match r.kind {
            RecentKind::Command => input
                .commands
                .iter()
                .find(|c| c.id.0 == r.key && c.section != Section::PinnedProjects)
                .map(|c| {
                    let mut row = command_row(c, Vec::new());
                    row.key = format!("recent:cmd:{}", c.id.0);
                    row
                }),
            _ => recent_row(r),
        })
        .collect();
    if !recent_rows.is_empty() {
        groups.push(Group {
            kind: GroupKind::Recent,
            title: "Recent".into(),
            rows: recent_rows,
        });
    }
    groups.extend(
        Section::ALL
            .into_iter()
            .filter(|s| *s != Section::PinnedProjects)
            .filter_map(section_group),
    );
    groups
}

/// Merge commands, id hits, search hits and recents into ordered groups for `input.query`.
///
/// With a blank query: the pinned projects, `Recent`, then one `AllCommands` group per section. Otherwise, omitting
/// empty groups: `ExactId`, `Commands` (strong matches), `Ids`, `Search`, `MoreCommands` (weak
/// matches), then a `Fallback` row that is always present. See [`is_strong`] for "strong".
#[must_use]
pub fn rank(input: &Input<'_>) -> Vec<Group> {
    let query = input.query.trim();
    if query.is_empty() {
        return empty_query_groups(input);
    }
    let query_lower = query.to_lowercase();
    let pattern = make_pattern(query);
    let mut matcher = Matcher::new(Config::DEFAULT);

    let mut strong: Vec<(u32, usize, Row)> = Vec::new();
    let mut weak: Vec<(u32, usize, Row)> = Vec::new();
    for (index, command) in input.commands.iter().enumerate() {
        if let Some(m) = match_command(&mut matcher, &pattern, &query_lower, command) {
            let entry = (m.score, index, command_row(command, m.title_spans));
            if m.strong {
                strong.push(entry);
            } else {
                weak.push(entry);
            }
        }
    }
    let sorted = |mut v: Vec<(u32, usize, Row)>| -> Vec<Row> {
        v.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        v.into_iter().map(|(_, _, row)| row).collect()
    };

    let mut seen: HashSet<&str> = HashSet::new();
    let mut exact = Vec::new();
    for hit in input.id_hits.iter().filter(|h| h.exact) {
        if seen.insert(hit.id.as_str()) {
            exact.push(id_row(hit));
        }
    }
    let mut ids = Vec::new();
    for hit in input.id_hits.iter().filter(|h| !h.exact) {
        if seen.insert(hit.id.as_str()) {
            ids.push(id_row(hit));
        }
    }
    let mut search = Vec::new();
    for hit in input.search_hits {
        if !seen.insert(hit.id.as_str()) {
            continue;
        }
        let title_spans = score_with(&mut matcher, &pattern, &hit.title)
            .map(|(_, spans)| spans)
            .unwrap_or_default();
        search.push(Row {
            key: format!("search:{}", hit.id),
            target: RowTarget::Entity {
                kind: hit.kind,
                id: hit.id.clone(),
                plan_id: hit.plan_id.clone(),
                project_id: hit.project_id.clone(),
            },
            title: hit.title.clone(),
            subtitle: hit.snippet.clone(),
            status: None,
            shortcut: None,
            title_spans,
            id_span: None,
            enabled: Ok(()),
        });
    }

    let fallback = Row {
        key: "fallback".into(),
        target: RowTarget::SearchFallback {
            query: query.to_owned(),
        },
        title: format!("Search for \"{query}\""),
        subtitle: None,
        status: None,
        shortcut: None,
        title_spans: Vec::new(),
        id_span: None,
        enabled: Ok(()),
    };

    let mut groups = Vec::new();
    let mut push = |kind: GroupKind, title: &str, rows: Vec<Row>| {
        if !rows.is_empty() {
            groups.push(Group {
                kind,
                title: title.into(),
                rows,
            });
        }
    };
    push(GroupKind::ExactId, "Exact match", exact);
    push(GroupKind::Commands, "Commands", sorted(strong));
    push(GroupKind::Ids, "Plans and tasks by id", ids);
    push(GroupKind::Search, "Search results", search);
    push(GroupKind::MoreCommands, "More commands", sorted(weak));
    push(GroupKind::Fallback, "Search", vec![fallback]);
    groups
}

/// The row selected by default: the first row of the first group.
#[must_use]
pub fn first_selectable(groups: &[Group]) -> Option<&Row> {
    groups.iter().find_map(|g| g.rows.first())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(id: &str, title: &str, keywords: &[&str], section: Section) -> Command {
        Command {
            id: CommandId(id.into()),
            title: title.into(),
            keywords: keywords.iter().map(|k| (*k).into()).collect(),
            note: None,
            section,
            shortcut: None,
            enabled: Ok(()),
        }
    }

    fn catalogue() -> Vec<Command> {
        let mut start = cmd("start-run", "Start run", &["execute"], Section::Run);
        start.enabled = Err("Open a plan first".into());
        let mut plans = cmd(
            "open-plans",
            "Open plans",
            &["home", "list"],
            Section::Navigate,
        );
        plans.shortcut = Some(Shortcut("⌘1".into()));
        vec![
            plans,
            cmd("open-search", "Open search", &["find"], Section::Navigate),
            cmd("new-chat", "New thread", &[], Section::Chat),
            start,
            cmd("zoom-in", "Zoom in", &["bigger"], Section::View),
        ]
    }

    fn id_hit(id: &str, kind: EntityKind, exact: bool) -> IdHit {
        IdHit {
            kind,
            id: id.into(),
            plan_id: (kind == EntityKind::Task).then(|| "p1".to_string()),
            title: format!("Title of {id}"),
            subtitle: Some("sub".into()),
            status: Some("PENDING".into()),
            matched: Span { start: 0, end: 4 },
            exact,
        }
    }

    fn search_hit(id: &str, title: &str) -> SearchHit {
        SearchHit {
            kind: EntityKind::Task,
            id: id.into(),
            plan_id: Some("p1".into()),
            project_id: None,
            title: title.into(),
            snippet: Some("snip".into()),
        }
    }

    fn input<'a>(
        query: &'a str,
        commands: &'a [Command],
        id_hits: &'a [IdHit],
        search_hits: &'a [SearchHit],
        recents: &'a [Recent],
    ) -> Input<'a> {
        Input {
            query,
            commands,
            id_hits,
            search_hits,
            recents,
        }
    }

    fn kinds(groups: &[Group]) -> Vec<GroupKind> {
        groups.iter().map(|g| g.kind).collect()
    }

    fn spanned(title: &str, spans: &[Span]) -> String {
        let chars: Vec<char> = title.chars().collect();
        spans
            .iter()
            .flat_map(|s| chars[s.start as usize..s.end as usize].iter())
            .collect()
    }

    #[test]
    fn spans_for_fuzzy_match() {
        let (_, spans) = score("opl", "Open plans").expect("matches");
        assert_eq!(spanned("Open plans", &spans).to_lowercase(), "opl");
        assert_eq!(spans[0].start, 0);
    }

    #[test]
    fn spans_merge_contiguous_chars() {
        let (_, spans) = score("plan", "Open plans").expect("matches");
        assert_eq!(spans, vec![Span { start: 5, end: 9 }]);
    }

    #[test]
    fn spans_are_char_offsets_not_bytes() {
        let (_, spans) = score("dir", "Añadir").expect("matches");
        assert_eq!(spans, vec![Span { start: 3, end: 6 }]);
        let (_, spans) = score("ñad", "Añadir").expect("matches");
        assert_eq!(spans, vec![Span { start: 1, end: 4 }]);
    }

    #[test]
    fn score_rejects_non_matches_and_blank() {
        assert!(score("xyz", "Open plans").is_none());
        assert!(score("   ", "Open plans").is_none());
        assert!(score("PLANS", "open plans").is_some());
    }

    #[test]
    fn full_id_exact_hit_comes_first() {
        let cmds = catalogue();
        let ids = [id_hit("0123", EntityKind::Plan, true)];
        let groups = rank(&input("0123", &cmds, &ids, &[], &[]));
        assert_eq!(groups[0].kind, GroupKind::ExactId);
        assert_eq!(groups[0].title, "Exact match");
        assert_eq!(first_selectable(&groups).expect("row").key, "plan:0123");
        assert_eq!(groups[0].rows[0].id_span, Some(Span { start: 0, end: 4 }));
    }

    #[test]
    fn fragment_hit_lands_after_strong_commands() {
        let cmds = catalogue();
        let ids = [id_hit("abcd", EntityKind::Task, false)];
        let groups = rank(&input("open", &cmds, &ids, &[], &[]));
        assert_eq!(
            kinds(&groups),
            vec![GroupKind::Commands, GroupKind::Ids, GroupKind::Fallback]
        );
        assert_eq!(groups[1].title, "Plans and tasks by id");
        let keys: Vec<_> = groups[0].rows.iter().map(|r| r.key.as_str()).collect();
        assert_eq!(keys, vec!["cmd:open-plans", "cmd:open-search"]);
    }

    #[test]
    fn all_groups_in_order() {
        let cmds = catalogue();
        let ids = [
            id_hit("e1", EntityKind::Plan, true),
            id_hit("f1", EntityKind::Task, false),
        ];
        let search = [search_hit("s1", "Open the door")];
        let groups = rank(&input("opl", &cmds, &ids, &search, &[]));
        assert_eq!(
            kinds(&groups),
            vec![
                GroupKind::ExactId,
                GroupKind::Ids,
                GroupKind::Search,
                GroupKind::MoreCommands,
                GroupKind::Fallback
            ]
        );
        let groups = rank(&input("plans", &cmds, &ids, &search, &[]));
        assert_eq!(
            kinds(&groups),
            vec![
                GroupKind::ExactId,
                GroupKind::Commands,
                GroupKind::Ids,
                GroupKind::Search,
                GroupKind::Fallback
            ]
        );
        assert_eq!(groups[3].title, "Search results");
        assert_eq!(groups[4].rows[0].title, "Search for \"plans\"");
    }

    #[test]
    fn fuzzy_match_is_a_weak_command_with_spans() {
        let cmds = catalogue();
        let groups = rank(&input("opl", &cmds, &[], &[], &[]));
        assert_eq!(groups[0].kind, GroupKind::MoreCommands);
        let row = &groups[0].rows[0];
        assert_eq!(row.key, "cmd:open-plans");
        assert_eq!(spanned(&row.title, &row.title_spans).to_lowercase(), "opl");
    }

    #[test]
    fn keyword_only_match_has_no_title_spans() {
        let cmds = catalogue();
        let groups = rank(&input("home", &cmds, &[], &[], &[]));
        assert_eq!(groups[0].kind, GroupKind::Commands);
        let row = &groups[0].rows[0];
        assert_eq!(row.key, "cmd:open-plans");
        assert!(row.title_spans.is_empty());
        assert_eq!(row.shortcut, Some(Shortcut("⌘1".into())));
    }

    #[test]
    fn disabled_commands_rank_with_their_reason() {
        let cmds = catalogue();
        let groups = rank(&input("start", &cmds, &[], &[], &[]));
        let row = &groups[0].rows[0];
        assert_eq!(row.key, "cmd:start-run");
        assert_eq!(row.enabled, Err("Open a plan first".into()));
        assert_eq!(row.title_spans, vec![Span { start: 0, end: 5 }]);
    }

    #[test]
    fn search_hits_dedupe_against_id_hits_and_each_other() {
        let cmds = catalogue();
        let ids = [id_hit("dup", EntityKind::Task, false)];
        let search = [
            search_hit("dup", "Dup title"),
            search_hit("other", "Other title"),
            search_hit("other", "Other title"),
        ];
        let groups = rank(&input("title", &cmds, &ids, &search, &[]));
        let g = groups
            .iter()
            .find(|g| g.kind == GroupKind::Search)
            .expect("search");
        assert_eq!(g.rows.len(), 1);
        assert_eq!(g.rows[0].key, "search:other");
        assert_eq!(
            g.rows[0].target,
            RowTarget::Entity {
                kind: EntityKind::Task,
                id: "other".into(),
                plan_id: Some("p1".into()),
                project_id: None,
            }
        );
        assert_eq!(spanned("Other title", &g.rows[0].title_spans), "title");
    }

    #[test]
    fn id_hits_dedupe_between_exact_and_fragment() {
        let cmds = catalogue();
        let ids = [
            id_hit("same", EntityKind::Plan, true),
            id_hit("same", EntityKind::Plan, false),
        ];
        let groups = rank(&input("zzzz", &cmds, &ids, &[], &[]));
        assert_eq!(
            kinds(&groups),
            vec![GroupKind::ExactId, GroupKind::Fallback]
        );
    }

    #[test]
    fn empty_query_shows_recents_then_sections() {
        let cmds = catalogue();
        let recents = [
            Recent {
                kind: RecentKind::Plan,
                key: "p1".into(),
                plan_id: None,
                title: "A plan".into(),
                subtitle: None,
            },
            Recent {
                kind: RecentKind::Command,
                key: "zoom-in".into(),
                plan_id: None,
                title: "stale title".into(),
                subtitle: None,
            },
            Recent {
                kind: RecentKind::Command,
                key: "gone".into(),
                plan_id: None,
                title: "Gone".into(),
                subtitle: None,
            },
            Recent {
                kind: RecentKind::Task,
                key: "t1".into(),
                plan_id: Some("p1".into()),
                title: "A task".into(),
                subtitle: Some("in plan".into()),
            },
        ];
        let groups = rank(&input("   ", &cmds, &[], &[], &recents));
        assert_eq!(
            kinds(&groups),
            vec![
                GroupKind::Recent,
                GroupKind::AllCommands(Section::Navigate),
                GroupKind::AllCommands(Section::Run),
                GroupKind::AllCommands(Section::Chat),
                GroupKind::AllCommands(Section::View),
            ]
        );
        let titles: Vec<_> = groups.iter().map(|g| g.title.as_str()).collect();
        assert_eq!(titles, vec!["Recent", "Go to", "Run", "Thread", "View"]);
        let recent_keys: Vec<_> = groups[0].rows.iter().map(|r| r.key.as_str()).collect();
        assert_eq!(
            recent_keys,
            vec!["recent:plan:p1", "recent:cmd:zoom-in", "recent:task:t1"]
        );
        assert_eq!(groups[0].rows[1].title, "Zoom in");
        let nav: Vec<_> = groups[1].rows.iter().map(|r| r.key.as_str()).collect();
        assert_eq!(nav, vec!["cmd:open-plans", "cmd:open-search"]);
        assert!(groups[2].rows[0].enabled.is_err());
        assert!(groups.iter().all(|g| g.kind != GroupKind::Fallback));
    }

    #[test]
    fn empty_query_without_recents_starts_with_sections() {
        let cmds = catalogue();
        let groups = rank(&input("", &cmds, &[], &[], &[]));
        assert_eq!(groups[0].kind, GroupKind::AllCommands(Section::Navigate));
    }

    #[test]
    fn no_match_is_only_the_fallback() {
        let cmds = catalogue();
        let groups = rank(&input("  qqzzx ", &cmds, &[], &[], &[]));
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].kind, GroupKind::Fallback);
        let row = first_selectable(&groups).expect("row");
        assert_eq!(row.key, "fallback");
        assert_eq!(row.title, "Search for \"qqzzx\"");
        assert_eq!(
            row.target,
            RowTarget::SearchFallback {
                query: "qqzzx".into()
            }
        );
    }

    #[test]
    fn commands_sort_by_score_then_catalogue_order() {
        let cmds = vec![
            cmd("a", "Reopen plans", &[], Section::Plan),
            cmd("b", "Open plans", &[], Section::Plan),
            cmd("c", "Open plans too", &[], Section::Plan),
        ];
        let groups = rank(&input("open plans", &cmds, &[], &[], &[]));
        let keys: Vec<_> = groups[0].rows.iter().map(|r| r.key.as_str()).collect();
        assert_eq!(keys.len(), 3);
        // Equal scores keep catalogue order; a prefix match is never below a mid-word match.
        let pos = |k: &str| keys.iter().position(|x| *x == k).expect("present");
        assert!(pos("cmd:b") < pos("cmd:a"));
        assert!(pos("cmd:b") < pos("cmd:c"));
    }

    #[test]
    fn unicode_title_spans_are_char_offsets() {
        let cmds = vec![cmd("add", "Añadir tarea", &[], Section::Plan)];
        let groups = rank(&input("dir", &cmds, &[], &[], &[]));
        let row = &groups[0].rows[0];
        assert_eq!(row.title_spans, vec![Span { start: 3, end: 6 }]);
        assert_eq!(spanned(&row.title, &row.title_spans), "dir");
    }

    #[test]
    fn section_titles() {
        let titles: Vec<_> = Section::ALL.iter().map(Section::title).collect();
        assert_eq!(
            titles,
            vec![
                "Pinned projects",
                "Go to",
                "Plan",
                "Run",
                "Thread",
                "Actions",
                "Settings",
                "View",
                "Help",
                "Projects"
            ]
        );
    }
}
