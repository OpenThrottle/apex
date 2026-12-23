//! The task screen's Changes tab (plan 01a263bd): the task's own commits, one commit's diff in the
//! review the chat's changes use, the reviewer's comments on its lines, and what they do with them:
//! send the drafts to the agent, or approve the work at the review gate.
//!
//! A draft is the daemon's (`taskReview.addComment` and the rest), so it survives a relaunch and
//! shows on every paired device. It is about a line of one commit, which never changes, so it
//! stays where it was written. There are no "looked at" marks here.

use ot_client::domain::{
    NewTaskReviewComment, ReviewSide, TaskId, TaskReviewComment, TaskReviewCommentId,
    TaskReviewRound, TaskReviewState,
};
use ot_client::{TaskChanges, TaskReview};

use crate::changes_find::{ChangesFind, FindMatch};
use crate::chat_changes::{
    ChangesInput, ChangesReviewView, DiffHunkView, DiffLineKindView, DiffLineView, LineCommentView,
    ReviewCommentView, ReviewProgressView, ReviewRepositoryView, ReviewSelectedView,
    changed_file_view, file_kind_label, hunk_views, review_dirs, review_paths,
};
use crate::client::ClientFailure;
use crate::common::{IN_REVIEW, Tone, count_of};
use crate::diff_options::DiffOptions;
use crate::effect::Effect;
use crate::stepper::StepDirection;
use crate::toasts::Toast;

/// The key the review's one repository goes by.
const KEY: &str = "task";

/// What the user can do in the Changes tab. A UI sends these through `Intent::TaskChanges`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskChangesInput {
    /// Show another of the task's commits.
    SelectCommit { sha: String },
    /// What the shared review and its comment box send: `SelectFile`, `StepFile`,
    /// `PickCommentLine`, `SetCommentText` and `SubmitComment`. The chat's other inputs do
    /// nothing here.
    Review { input: ChangesInput },
    /// Put a draft in the comment box to change it (`LineCommentView::id`).
    EditComment { id: String },
    /// Leave the draft being edited as it was.
    CancelEdit,
    /// Delete a draft.
    DeleteComment { id: String },
    /// Send every draft to the agent.
    Send,
    /// Let the task's work through the review gate.
    Approve,
}

/// What can happen to the Changes tab.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Loaded {
        generation: u64,
        outcome: Result<(TaskChanges, TaskReview), ClientFailure>,
    },
    /// A draft was written or changed.
    CommentSaved {
        task_id: TaskId,
        outcome: Result<TaskReviewComment, ClientFailure>,
    },
    CommentDeleted {
        task_id: TaskId,
        id: TaskReviewCommentId,
        outcome: Result<(), ClientFailure>,
    },
    /// The drafts were sent to the agent.
    Sent {
        task_id: TaskId,
        outcome: Result<(), ClientFailure>,
    },
    /// The task was let through the gate.
    Approved {
        task_id: TaskId,
        outcome: Result<(), ClientFailure>,
    },
}

/// Where the task's review stands, and what the reviewer can do about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskReviewBarView {
    /// "In review" or "Changes requested"; none when nothing is unresolved.
    pub state_label: Option<String>,
    pub tone: Tone,
    /// A sentence on what happens next.
    pub note: Option<String>,
    /// What the agent answered the last comments with, until new ones are sent.
    pub reply: Option<String>,
    /// "Send 2 comments".
    pub send_label: String,
    /// Draw the send button: there are drafts.
    pub show_send: bool,
    pub can_send: bool,
    pub send_disabled_reason: Option<String>,
    /// Draw the approve button: the task is at the gate.
    pub show_approve: bool,
    pub can_approve: bool,
    pub approve_disabled_reason: Option<String>,
}

/// One of the task's commits in the picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskCommitView {
    pub sha: String,
    /// "a1b2c3d feat: subject", with the drafts on it: "… · 2 comments".
    pub label: String,
    pub at_ms: i64,
    pub selected: bool,
}

/// The Changes tab, ready to draw.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskChangesView {
    pub loading: bool,
    /// What went wrong reading the commits.
    pub error: Option<String>,
    /// What to say when there is nothing to show.
    pub empty_message: Option<String>,
    /// The task's commits, newest first. Draw a picker when there is more than one.
    pub commits: Vec<TaskCommitView>,
    /// The commit shown, as the picker labels it.
    pub commit_label: Option<String>,
    /// "3 comments": the drafts on every commit of the task. None without any.
    pub drafts_label: Option<String>,
    /// The state of the review and its buttons; none when there is nothing to say or do.
    pub bar: Option<TaskReviewBarView>,
    /// Why the diff is not all there, when it is not.
    pub note: Option<String>,
    /// The files and the selected file's diff: the chat review's view, with no tabs and one
    /// repository.
    pub review: Option<ChangesReviewView>,
}

/// The diff line the comment box is about, in the commit shown.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Pick {
    path: String,
    hunk: usize,
    line: usize,
}

/// The model behind [`TaskChangesView`].
#[derive(Clone, Debug, Default)]
pub struct TaskChangesModel {
    task: Option<TaskId>,
    generation: u64,
    loading: bool,
    loaded: Option<TaskChanges>,
    comments: Vec<TaskReviewComment>,
    /// The rounds of review, oldest first.
    rounds: Vec<TaskReviewRound>,
    /// Why the daemon would not take the drafts now.
    send_refusal: Option<String>,
    error: Option<String>,
    /// The commit the user picked; the newest while unset.
    wanted: Option<String>,
    /// The file shown; the first while unset or gone.
    selected: Option<String>,
    pick: Option<Pick>,
    text: String,
    /// The draft the comment box is changing.
    editing: Option<TaskReviewCommentId>,
    /// A comment is on its way to the daemon.
    saving: bool,
    /// The review is being sent or approved.
    acting: bool,
    /// How diffs are drawn on this device; hiding whitespace is asked of the daemon.
    options: DiffOptions,
    /// Find in diff (⌘F).
    find: ChangesFind,
}

/// Which side of the diff a line is on, and its number there.
fn place(line: &DiffLineView) -> Option<(ReviewSide, u32)> {
    match line.kind {
        DiffLineKindView::Removed => line.old_line.map(|n| (ReviewSide::Old, n)),
        DiffLineKindView::Added | DiffLineKindView::Context => {
            line.new_line.map(|n| (ReviewSide::New, n))
        }
    }
}

impl TaskChangesModel {
    /// The tab of `task`, with nothing read yet. `generation` continues `self`'s, so an answer to
    /// the last task's load is still told apart.
    pub(crate) fn reset(&mut self, task: TaskId) {
        *self = Self {
            task: Some(task),
            generation: self.generation + 1,
            options: self.options,
            ..Self::default()
        };
    }

    /// Take the device's diff display options without reading anything: a task's changes are
    /// read when it opens.
    pub(crate) const fn use_options(&mut self, options: DiffOptions) {
        self.options = options;
    }

    /// Take the options and, when hiding whitespace changed, read the commit again.
    pub(crate) fn set_options(&mut self, options: DiffOptions) -> Vec<Effect> {
        let refetch = options.hide_whitespace != self.options.hide_whitespace;
        self.options = options;
        if refetch && self.loaded.is_some() {
            self.load()
        } else {
            Vec::new()
        }
    }

    /// Read the commits, the diff and the comments again.
    pub(crate) fn load(&mut self) -> Vec<Effect> {
        let Some(task_id) = self.task else {
            return Vec::new();
        };
        self.generation += 1;
        self.loading = true;
        // A commit that lands while a comment is being written must not move the diff under it.
        let writing = self.pick.is_some() || self.editing.is_some();
        let sha = self
            .wanted
            .clone()
            .or_else(|| self.loaded.as_ref()?.sha.clone().filter(|_| writing));
        vec![Effect::LoadTaskChanges {
            task_id,
            sha,
            ignore_whitespace: self.options.hide_whitespace,
            generation: self.generation,
        }]
    }

    /// How many comments are written and not sent.
    #[must_use]
    pub fn drafts(&self) -> u32 {
        let drafts = self.comments.iter().filter(|c| c.round_id.is_none());
        u32::try_from(drafts.count()).unwrap_or(u32::MAX)
    }

    pub(crate) fn update(&mut self, event: Event) -> Vec<Effect> {
        match event {
            Event::Loaded {
                generation,
                outcome,
            } => {
                if generation != self.generation {
                    return Vec::new();
                }
                self.loading = false;
                match outcome {
                    Ok((changes, review)) => {
                        if self.loaded.as_ref().is_none_or(|l| l.sha != changes.sha) {
                            self.pick = None;
                        }
                        self.error = None;
                        self.loaded = Some(changes);
                        self.comments = review.comments;
                        self.rounds = review.rounds;
                        self.send_refusal = review.send_refusal;
                        if self.editing.is_some_and(|id| self.draft(id).is_none()) {
                            self.stop_editing();
                        }
                    }
                    Err(failure) => self.error = failure.display(),
                }
                Vec::new()
            }
            Event::CommentSaved { task_id, outcome } => {
                let here = self.task == Some(task_id);
                if here {
                    self.saving = false;
                }
                match outcome {
                    Ok(comment) if here => {
                        match self.comments.iter_mut().find(|c| c.id == comment.id) {
                            Some(known) => *known = comment,
                            None => self.comments.push(comment),
                        }
                        self.editing = None;
                        self.pick = None;
                        self.text.clear();
                        Vec::new()
                    }
                    Ok(_) => Vec::new(),
                    Err(failure) => Toast::action_failed("Could not save the comment", &failure),
                }
            }
            Event::CommentDeleted {
                task_id,
                id,
                outcome,
            } => match outcome {
                Ok(()) => {
                    if self.task == Some(task_id) {
                        self.comments.retain(|c| c.id != id);
                        if self.editing == Some(id) {
                            self.stop_editing();
                        }
                    }
                    Vec::new()
                }
                Err(failure) => Toast::action_failed("Could not delete the comment", &failure),
            },
            Event::Sent { task_id, outcome } => self.acted(
                task_id,
                outcome,
                "Comments sent to the agent",
                "Could not send the comments",
            ),
            Event::Approved { task_id, outcome } => self.acted(
                task_id,
                outcome,
                "Task approved",
                "Could not approve the task",
            ),
        }
    }

    /// Sending or approving ended: say so, and read the review as it is now.
    fn acted(
        &mut self,
        task_id: TaskId,
        outcome: Result<(), ClientFailure>,
        done: &str,
        failed: &str,
    ) -> Vec<Effect> {
        let here = self.task == Some(task_id);
        if here {
            self.acting = false;
        }
        match outcome {
            Ok(()) => {
                let mut effects = vec![Effect::Toast(Toast::success(done).with_key("task-review"))];
                if here {
                    effects.extend(self.load());
                }
                effects
            }
            Err(failure) => Toast::action_failed(failed, &failure),
        }
    }

    pub(crate) fn input(&mut self, input: TaskChangesInput) -> Vec<Effect> {
        match input {
            TaskChangesInput::SelectCommit { sha } => {
                let shown = self.loaded.as_ref().and_then(|l| l.sha.as_ref());
                if shown == Some(&sha) && self.wanted.as_ref().is_none_or(|w| *w == sha) {
                    return Vec::new();
                }
                self.stop_editing();
                self.pick = None;
                self.wanted = Some(sha);
                self.load()
            }
            TaskChangesInput::Review { input } => self.review_input(input),
            TaskChangesInput::EditComment { id } => {
                let Some(comment) = id.parse().ok().and_then(|id| self.draft(id)).cloned() else {
                    return Vec::new();
                };
                self.editing = Some(comment.id);
                self.pick = None;
                self.text = comment.body;
                Vec::new()
            }
            TaskChangesInput::CancelEdit => {
                self.stop_editing();
                Vec::new()
            }
            TaskChangesInput::DeleteComment { id } => {
                let (Some(task_id), Some(id)) = (
                    self.task,
                    id.parse().ok().and_then(|id| self.draft(id)).map(|c| c.id),
                ) else {
                    return Vec::new();
                };
                vec![Effect::DeleteTaskComment { task_id, id }]
            }
            TaskChangesInput::Send => {
                let Some(task_id) = self.task.filter(|_| {
                    self.review_bar()
                        .is_some_and(|bar| bar.show_send && bar.can_send)
                }) else {
                    return Vec::new();
                };
                self.acting = true;
                vec![Effect::SendTaskReview { task_id }]
            }
            TaskChangesInput::Approve => {
                let Some(task_id) = self.task.filter(|_| {
                    self.review_bar()
                        .is_some_and(|bar| bar.show_approve && bar.can_approve)
                }) else {
                    return Vec::new();
                };
                self.acting = true;
                vec![Effect::ApproveTaskReview { task_id }]
            }
        }
    }

    fn review_input(&mut self, input: ChangesInput) -> Vec<Effect> {
        let mut find = std::mem::take(&mut self.find);
        let handled = find.handle(&input, &|query| self.find_in(query));
        self.find = find;
        if let Some(show) = handled {
            if let Some((_, path)) = show {
                self.selected = Some(path);
            }
            return Vec::new();
        }
        match input {
            ChangesInput::SelectFile { path, .. } => self.selected = Some(path),
            ChangesInput::StepFile { direction } => {
                let order = self.order();
                let at = self
                    .shown_path(&order)
                    .and_then(|path| order.iter().position(|p| *p == path));
                let to = match (at, direction) {
                    (Some(at), StepDirection::Next) => at.checked_add(1),
                    (Some(at), StepDirection::Previous) => at.checked_sub(1),
                    (None, _) => None,
                };
                if let Some(path) = to.and_then(|to| order.get(to)) {
                    self.selected = Some(path.clone());
                }
            }
            ChangesInput::PickCommentLine { hunk, line } => {
                let Some(path) = self.shown_path(&self.order()) else {
                    return Vec::new();
                };
                let pick = Pick {
                    path,
                    hunk: hunk as usize,
                    line: line as usize,
                };
                if self.line_at(&pick).is_some() {
                    if self.editing.is_some() {
                        self.stop_editing();
                    }
                    self.pick = (self.pick.as_ref() != Some(&pick)).then_some(pick);
                }
            }
            ChangesInput::SetCommentText { text } => self.text = text,
            ChangesInput::SubmitComment => return self.submit(),
            _ => {}
        }
        Vec::new()
    }

    fn submit(&mut self) -> Vec<Effect> {
        let body = self.text.trim().to_owned();
        let Some(task_id) = self.task.filter(|_| !self.saving && !body.is_empty()) else {
            return Vec::new();
        };
        if let Some(id) = self.editing {
            self.saving = true;
            return vec![Effect::UpdateTaskComment { task_id, id, body }];
        }
        let Some((side, line, line_text)) = self.pick.as_ref().and_then(|p| self.line_at(p)) else {
            return Vec::new();
        };
        let (Some(pick), Some(commit_sha)) =
            (&self.pick, self.loaded.as_ref().and_then(|l| l.sha.clone()))
        else {
            return Vec::new();
        };
        let comment = NewTaskReviewComment {
            commit_sha,
            path: pick.path.clone(),
            side,
            line,
            line_text,
            body,
        };
        self.saving = true;
        vec![Effect::AddTaskComment { task_id, comment }]
    }

    fn stop_editing(&mut self) {
        if self.editing.take().is_some() {
            self.text.clear();
        }
    }

    fn draft(&self, id: TaskReviewCommentId) -> Option<&TaskReviewComment> {
        self.comments
            .iter()
            .find(|c| c.id == id && c.round_id.is_none())
    }

    /// The picked line: its side, its number and its text.
    fn line_at(&self, pick: &Pick) -> Option<(ReviewSide, u32, String)> {
        let file = self
            .loaded
            .as_ref()?
            .diff
            .files
            .iter()
            .find(|f| f.path == pick.path)?;
        let hunks = hunk_views(&file.hunks, None);
        let line = hunks.get(pick.hunk)?.lines.get(pick.line)?;
        let (side, number) = place(line)?;
        Some((side, number, line.text.clone()))
    }

    /// The files in the order the list shows them.
    fn order(&self) -> Vec<String> {
        self.loaded
            .as_ref()
            .map_or_else(Vec::new, |l| review_paths(&l.diff.files))
    }

    /// Every match of `query` in the loaded files, in the order the review lists them.
    fn find_in(&self, query: &str) -> Vec<FindMatch> {
        let Some(loaded) = &self.loaded else {
            return Vec::new();
        };
        let files = self.order().into_iter().filter_map(|path| {
            let file = loaded.diff.files.iter().find(|f| f.path == path)?;
            Some((KEY, file))
        });
        crate::changes_find::find_matches(query, files)
    }

    fn shown_path(&self, order: &[String]) -> Option<String> {
        self.selected
            .as_ref()
            .filter(|path| order.contains(path))
            .or_else(|| order.first())
            .cloned()
    }

    fn comment_view(&self, path: &str) -> ReviewCommentView {
        let target = match self.editing.and_then(|id| self.draft(id)) {
            Some(draft) => Some((
                format!("{}:{}", draft.path, draft.line),
                draft.line_text.clone(),
            )),
            None => self
                .pick
                .as_ref()
                .filter(|pick| pick.path == path)
                .and_then(|pick| self.line_at(pick))
                .map(|(_, line, text)| (format!("{path}:{line}"), text)),
        };
        let editing = self.editing.is_some();
        let disabled = if self.saving {
            Some("Saving…")
        } else if target.is_none() {
            Some("Pick a line first")
        } else if self.text.trim().is_empty() {
            Some("Write a comment first")
        } else {
            None
        };
        ReviewCommentView {
            line_text: target.as_ref().map(|(_, text)| text.clone()),
            target: target.map(|(target, _)| target),
            text: self.text.clone(),
            placeholder: "Pick a line number, then comment on it".to_owned(),
            submit_label: if editing {
                "Save comment"
            } else {
                "Add comment"
            }
            .to_owned(),
            can_submit: disabled.is_none(),
            submit_disabled_reason: disabled.map(str::to_owned),
            editing,
        }
    }

    /// The comments on `path` in the commit shown, under their lines.
    fn annotate(&self, hunks: &mut [DiffHunkView], sha: &str, path: &str) {
        let here: Vec<&TaskReviewComment> = self
            .comments
            .iter()
            .filter(|c| c.commit_sha == sha && c.path == path)
            .collect();
        if here.is_empty() {
            return;
        }
        for line in hunks.iter_mut().flat_map(|h| &mut h.lines) {
            let Some(at) = place(line) else { continue };
            line.comments = here
                .iter()
                .filter(|c| (c.side, c.line) == at)
                .map(|c| LineCommentView {
                    id: c.id.to_string(),
                    body: c.body.clone(),
                    can_edit: c.round_id.is_none(),
                    editing: self.editing == Some(c.id),
                })
                .collect();
        }
    }

    /// Where the review stands and what can be done; none when there is nothing to say or do.
    fn review_bar(&self) -> Option<TaskReviewBarView> {
        let drafts = self.drafts();
        let state = |wanted| self.rounds.iter().any(|round| round.state == wanted);
        let awaiting = state(TaskReviewState::Awaiting);
        let requested = state(TaskReviewState::ChangesRequested);
        let reply = self
            .rounds
            .iter()
            .rev()
            .find(|round| round.state != TaskReviewState::Awaiting)
            .filter(|round| round.state == TaskReviewState::Addressed)
            .and_then(|round| round.reply.clone());
        if drafts == 0 && !awaiting && !requested && reply.is_none() {
            return None;
        }
        let (state_label, note) = if awaiting {
            (
                Some(IN_REVIEW),
                Some("The run waits here. Approve this task, or comment on its lines."),
            )
        } else if requested {
            (
                Some("Changes requested"),
                Some("The agent works your comments on the plan's next turn."),
            )
        } else {
            (None, None)
        };
        let busy = if self.acting {
            Some("Sending…")
        } else if self.saving {
            Some("Saving…")
        } else {
            None
        };
        let send_blocked = busy
            .map(str::to_owned)
            .or_else(|| self.send_refusal.clone());
        let approve_blocked = busy
            .or_else(|| (drafts > 0).then_some("Send your comments, or delete them, first"))
            .map(str::to_owned);
        Some(TaskReviewBarView {
            state_label: state_label.map(str::to_owned),
            tone: if awaiting {
                Tone::Warning
            } else if requested {
                Tone::Active
            } else {
                Tone::Neutral
            },
            note: note.map(str::to_owned),
            reply,
            send_label: format!("Send {}", count_of(drafts, "comment", "comments")),
            show_send: drafts > 0,
            can_send: drafts > 0 && send_blocked.is_none(),
            send_disabled_reason: send_blocked.filter(|_| drafts > 0),
            show_approve: awaiting,
            can_approve: awaiting && approve_blocked.is_none(),
            approve_disabled_reason: approve_blocked.filter(|_| awaiting),
        })
    }

    fn review_view(&self, changes: &TaskChanges, sha: &str) -> ChangesReviewView {
        let order = self.order();
        let shown = self.shown_path(&order);
        let found = if self.find.is_open() {
            self.find_in(self.find.query())
        } else {
            Vec::new()
        };
        let files: Vec<_> = changes
            .diff
            .files
            .iter()
            .map(|file| changed_file_view(file, false, false))
            .collect();
        let selected = shown.as_ref().and_then(|path| {
            let file = changes.diff.files.iter().find(|f| f.path == *path)?;
            let at = order.iter().position(|p| p == path)?;
            let picked = self
                .pick
                .as_ref()
                .filter(|pick| pick.path == *path)
                .map(|pick| (pick.hunk, pick.line));
            let mut hunks = hunk_views(&file.hunks, picked);
            self.annotate(&mut hunks, sha, path);
            let path_find = self.find.mark(&found, KEY, path, &mut hunks);
            Some(ReviewSelectedView {
                key: KEY.to_owned(),
                path: path.clone(),
                original_path: file.original_path.clone(),
                repository_name: String::new(),
                kind_label: file_kind_label(file.kind).to_owned(),
                additions: file.additions,
                deletions: file.deletions,
                binary: file.binary,
                submodule: file.submodule,
                hunks,
                position_label: format!("{} of {}", at + 1, order.len()),
                can_previous: at > 0,
                can_next: at + 1 < order.len(),
                looked_at: false,
                mark_label: String::new(),
                mark_shortcut: String::new(),
                can_mark: false,
                comment: self.comment_view(path),
                path_find,
                find_opened: self.find.opened(KEY, path),
            })
        });
        ChangesReviewView {
            tabs: Vec::new(),
            turn_picks: Vec::new(),
            commits: None,
            repositories: vec![ReviewRepositoryView {
                key: KEY.to_owned(),
                name: String::new(),
                branch_label: String::new(),
                files_label: count_of(
                    u32::try_from(files.len()).unwrap_or(u32::MAX),
                    "file changed",
                    "files changed",
                ),
                additions: files.iter().map(|f| f.additions).sum(),
                deletions: files.iter().map(|f| f.deletions).sum(),
                show_heading: false,
                dirs: review_dirs(KEY, &files, shown.as_deref()),
            }],
            selected,
            progress: ReviewProgressView::default(),
            options: self.options,
            find: self.find.view(&found),
        }
    }

    /// The tab as drawn.
    #[must_use]
    pub fn view(&self) -> TaskChangesView {
        let drafts = self.drafts();
        let mut view = TaskChangesView {
            loading: self.loading,
            error: self.error.clone(),
            drafts_label: (drafts > 0).then(|| count_of(drafts, "comment", "comments")),
            ..TaskChangesView::default()
        };
        let Some(changes) = &self.loaded else {
            view.empty_message =
                (self.loading && self.error.is_none()).then(|| "Loading changes…".to_owned());
            return view;
        };
        let Some(sha) = &changes.sha else {
            view.empty_message = Some(
                "No commits yet. A commit the loop makes for this task shows here once it lands."
                    .to_owned(),
            );
            return view;
        };
        let picked = self.wanted.as_ref().unwrap_or(sha);
        view.commits = changes
            .commits
            .iter()
            .map(|commit| {
                let on = self
                    .comments
                    .iter()
                    .filter(|c| c.round_id.is_none() && c.commit_sha == commit.sha)
                    .count();
                let mut label = format!(
                    "{} {}",
                    commit.sha.get(..7).unwrap_or(&commit.sha),
                    commit.subject
                );
                if on > 0 {
                    let on = u32::try_from(on).unwrap_or(u32::MAX);
                    label.push_str(&format!(" · {}", count_of(on, "comment", "comments")));
                }
                TaskCommitView {
                    sha: commit.sha.clone(),
                    label,
                    at_ms: commit.at.0,
                    selected: commit.sha == *picked,
                }
            })
            .collect();
        view.commit_label = view
            .commits
            .iter()
            .find(|c| c.selected)
            .map(|c| c.label.clone());
        view.note = changes
            .diff
            .truncated
            .then(|| "Some of the diff is left out for size.".to_owned());
        view.bar = self.review_bar();
        view.review = Some(self.review_view(changes, sha));
        view
    }
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{TaskReviewId, UnixMillis};
    use ot_client::{
        DiffHunk, DiffLine, DiffLineKind, FileChangeKind, FileDiff, RepoDiff, TaskCommit,
    };

    use super::*;
    use crate::client::FailureKind;
    use crate::script::{ReviewState, review_state_met};

    fn file(path: &str) -> FileDiff {
        let line = |kind, text: &str| DiffLine {
            kind,
            text: text.to_owned(),
            no_newline_at_eof: false,
        };
        FileDiff {
            path: path.to_owned(),
            original_path: None,
            kind: FileChangeKind::Modified,
            binary: false,
            additions: 1,
            deletions: 1,
            hunks: vec![DiffHunk {
                old_start: 7,
                old_lines: 2,
                new_start: 9,
                new_lines: 2,
                header: "@@ -7,2 +9,2 @@".to_owned(),
                lines: vec![
                    line(DiffLineKind::Context, "same"),
                    line(DiffLineKind::Removed, "old"),
                    line(DiffLineKind::Added, "new"),
                ],
            }],
            submodule: false,
            fingerprint: String::new(),
            looked_at: false,
        }
    }

    fn sha(n: u8) -> String {
        n.to_string().repeat(40)
    }

    /// The commits `shas`, newest first, with the first one's diff (or `shown`'s).
    fn changes(shas: &[u8], shown: u8) -> TaskChanges {
        TaskChanges {
            commits: shas
                .iter()
                .map(|n| TaskCommit {
                    sha: sha(*n),
                    subject: format!("feat: {n}"),
                    at: UnixMillis(i64::from(*n)),
                })
                .collect(),
            sha: Some(sha(shown)),
            diff: RepoDiff {
                files: vec![file("src/a.rs"), file("README.md"), file("src/b.rs")],
                ..RepoDiff::default()
            },
        }
    }

    fn comment(
        task_id: TaskId,
        n: u8,
        side: ReviewSide,
        line: u32,
        body: &str,
    ) -> TaskReviewComment {
        TaskReviewComment {
            id: TaskReviewCommentId::new_v7(),
            task_id,
            round_id: None,
            commit_sha: sha(n),
            path: "src/a.rs".to_owned(),
            side,
            line,
            line_text: "new".to_owned(),
            body: body.to_owned(),
            created_at: UnixMillis(1),
            updated_at: UnixMillis(1),
        }
    }

    fn answer(
        model: &mut TaskChangesModel,
        changes: TaskChanges,
        comments: Vec<TaskReviewComment>,
    ) {
        let generation = model.generation;
        model.update(Event::Loaded {
            generation,
            outcome: Ok((
                changes,
                TaskReview {
                    comments,
                    ..TaskReview::default()
                },
            )),
        });
    }

    fn model(
        comments: impl FnOnce(TaskId) -> Vec<TaskReviewComment>,
    ) -> (TaskChangesModel, TaskId) {
        let task = TaskId::new_v7();
        let mut model = TaskChangesModel::default();
        model.reset(task);
        assert_eq!(model.load().len(), 1);
        answer(&mut model, changes(&[2, 1], 2), comments(task));
        (model, task)
    }

    fn review(model: &mut TaskChangesModel, input: ChangesInput) -> Vec<Effect> {
        model.input(TaskChangesInput::Review { input })
    }

    fn selected(model: &TaskChangesModel) -> ReviewSelectedView {
        model
            .view()
            .review
            .and_then(|r| r.selected)
            .expect("a file is shown")
    }

    #[test]
    fn the_newest_commits_files_show_by_directory_and_step() {
        let (mut model, _) = model(|_| Vec::new());
        let view = model.view();
        assert_eq!(view.commits.len(), 2);
        assert!(view.commits[0].selected);
        assert_eq!(view.commit_label.as_deref(), Some("2222222 feat: 2"));
        assert_eq!(view.drafts_label, None);
        assert_eq!(selected(&model).path, "src/a.rs");
        review(
            &mut model,
            ChangesInput::StepFile {
                direction: StepDirection::Next,
            },
        );
        assert_eq!(selected(&model).path, "src/b.rs", "by directory");
        review(
            &mut model,
            ChangesInput::SelectFile {
                key: KEY.to_owned(),
                path: "README.md".to_owned(),
            },
        );
        let shown = selected(&model);
        assert_eq!(shown.path, "README.md");
        assert!(!shown.can_next && shown.can_previous && !shown.can_mark);
    }

    #[test]
    fn a_comment_goes_to_the_picked_line_of_the_commit_shown() {
        let (mut model, task) = model(|_| Vec::new());
        review(
            &mut model,
            ChangesInput::SetCommentText {
                text: " Why? ".to_owned(),
            },
        );
        assert!(review(&mut model, ChangesInput::SubmitComment).is_empty());
        assert_eq!(
            selected(&model).comment.submit_disabled_reason.as_deref(),
            Some("Pick a line first")
        );
        // The removed line counts in the old file, the added one in the new.
        for (line, side, number) in [(1, ReviewSide::Old, 8), (2, ReviewSide::New, 10)] {
            review(&mut model, ChangesInput::PickCommentLine { hunk: 0, line });
            assert_eq!(
                selected(&model).comment.target,
                Some(format!("src/a.rs:{number}"))
            );
            let mut again = model.clone();
            let [Effect::AddTaskComment { task_id, comment }] =
                &review(&mut again, ChangesInput::SubmitComment)[..]
            else {
                panic!("one comment");
            };
            assert_eq!(*task_id, task);
            assert_eq!((comment.side, comment.line), (side, number));
            assert_eq!(
                (comment.commit_sha.as_str(), comment.body.as_str()),
                (sha(2).as_str(), "Why?")
            );
            assert!(
                review(&mut again, ChangesInput::SubmitComment).is_empty(),
                "not twice while it saves"
            );
        }
        model.update(Event::CommentSaved {
            task_id: task,
            outcome: Ok(comment(task, 2, ReviewSide::New, 10, "Why?")),
        });
        let shown = selected(&model);
        assert_eq!(shown.comment.text, "");
        assert_eq!(shown.hunks[0].lines[2].comments[0].body, "Why?");
        assert!(shown.hunks[0].lines[0].comments.is_empty());
        assert_eq!(model.view().drafts_label.as_deref(), Some("1 comment"));
    }

    #[test]
    fn a_failed_save_keeps_the_text_and_says_so() {
        let (mut model, task) = model(|_| Vec::new());
        review(
            &mut model,
            ChangesInput::PickCommentLine { hunk: 0, line: 0 },
        );
        review(
            &mut model,
            ChangesInput::SetCommentText {
                text: "Why?".to_owned(),
            },
        );
        review(&mut model, ChangesInput::SubmitComment);
        let effects = model.update(Event::CommentSaved {
            task_id: task,
            outcome: Err(ClientFailure::new(FailureKind::NotFound, "gone")),
        });
        assert!(matches!(effects.as_slice(), [Effect::Toast(_)]));
        let box_view = selected(&model).comment;
        assert_eq!(box_view.text, "Why?");
        assert!(box_view.can_submit);
    }

    #[test]
    fn drafts_count_across_commits_and_show_only_on_their_own() {
        let (mut model, task) = model(|task| {
            let mut sent = comment(task, 2, ReviewSide::New, 9, "sent");
            sent.round_id = Some(TaskReviewId::new_v7());
            vec![
                comment(task, 2, ReviewSide::Old, 8, "on the newest"),
                comment(task, 1, ReviewSide::Old, 8, "on the first"),
                sent,
            ]
        });
        let view = model.view();
        assert_eq!(view.drafts_label.as_deref(), Some("2 comments"));
        assert_eq!(view.commits[1].label, "1111111 feat: 1 · 1 comment");
        let lines = selected(&model).hunks[0].lines.clone();
        assert_eq!(lines[1].comments.len(), 1);
        assert!(lines[1].comments[0].can_edit);
        assert!(!lines[0].comments[0].can_edit, "a sent one is history");

        let effects = model.input(TaskChangesInput::SelectCommit { sha: sha(1) });
        assert!(
            matches!(&effects[..], [Effect::LoadTaskChanges { task_id, sha: Some(asked), .. }]
                if *task_id == task && *asked == sha(1))
        );
        let comments = model.comments.clone();
        answer(&mut model, changes(&[2, 1], 1), comments);
        assert!(model.view().commits[1].selected);
        assert_eq!(
            selected(&model).hunks[0].lines[1].comments[0].body,
            "on the first"
        );
    }

    #[test]
    fn a_draft_is_edited_in_the_box_and_deleted() {
        let (mut model, task) = model(|task| vec![comment(task, 2, ReviewSide::New, 10, "Why?")]);
        let id = model.comments[0].id;
        model.input(TaskChangesInput::EditComment { id: id.to_string() });
        let box_view = selected(&model).comment;
        assert!(box_view.editing && box_view.can_submit);
        assert_eq!(box_view.text, "Why?");
        assert_eq!(box_view.target.as_deref(), Some("src/a.rs:10"));
        model.input(TaskChangesInput::CancelEdit);
        assert_eq!(selected(&model).comment.text, "");

        model.input(TaskChangesInput::EditComment { id: id.to_string() });
        review(
            &mut model,
            ChangesInput::SetCommentText {
                text: "Why not?".to_owned(),
            },
        );
        assert_eq!(
            review(&mut model, ChangesInput::SubmitComment),
            [Effect::UpdateTaskComment {
                task_id: task,
                id,
                body: "Why not?".to_owned()
            }]
        );
        model.update(Event::CommentSaved {
            task_id: task,
            outcome: Ok(TaskReviewComment {
                id,
                ..comment(task, 2, ReviewSide::New, 10, "Why not?")
            }),
        });
        assert_eq!(model.comments.len(), 1);
        assert_eq!(model.comments[0].body, "Why not?");

        assert_eq!(
            model.input(TaskChangesInput::DeleteComment { id: id.to_string() }),
            [Effect::DeleteTaskComment { task_id: task, id }]
        );
        model.update(Event::CommentDeleted {
            task_id: task,
            id,
            outcome: Ok(()),
        });
        assert_eq!(model.view().drafts_label, None);
    }

    #[test]
    fn a_commit_landing_while_a_comment_is_written_does_not_move_the_diff() {
        let (mut model, _) = model(|_| Vec::new());
        let asked = |effects: &[Effect]| match effects {
            [Effect::LoadTaskChanges { sha, .. }] => sha.clone(),
            other => panic!("one load: {other:?}"),
        };
        assert_eq!(asked(&model.load()), None, "the newest");
        review(
            &mut model,
            ChangesInput::PickCommentLine { hunk: 0, line: 0 },
        );
        assert_eq!(asked(&model.load()), Some(sha(2)));
    }

    #[test]
    fn a_task_with_no_commits_says_so_and_an_old_answer_is_ignored() {
        let mut model = TaskChangesModel::default();
        let (first, second) = (TaskId::new_v7(), TaskId::new_v7());
        model.reset(first);
        model.load();
        let stale = model.generation;
        model.reset(second);
        model.load();
        model.update(Event::Loaded {
            generation: stale,
            outcome: Ok((changes(&[1], 1), TaskReview::default())),
        });
        assert!(model.view().review.is_none());
        assert_eq!(
            model.view().empty_message.as_deref(),
            Some("Loading changes…")
        );
        answer(&mut model, TaskChanges::default(), Vec::new());
        let view = model.view();
        assert!(view.review.is_none() && view.commits.is_empty());
        assert!(
            view.empty_message
                .is_some_and(|m| m.starts_with("No commits yet"))
        );
    }

    /// The model with a commit, `comments` and the review's `rounds` loaded.
    fn reviewed(
        comments: Vec<TaskReviewComment>,
        rounds: &[(TaskReviewState, Option<&str>)],
        send_refusal: Option<&str>,
    ) -> TaskChangesModel {
        let mut model = TaskChangesModel::default();
        let task_id = TaskId::new_v7();
        model.reset(task_id);
        model.load();
        model.update(Event::Loaded {
            generation: model.generation,
            outcome: Ok((
                changes(&[1], 1),
                TaskReview {
                    comments,
                    rounds: rounds
                        .iter()
                        .map(|(state, reply)| TaskReviewRound {
                            id: TaskReviewId::new_v7(),
                            task_id,
                            state: *state,
                            message_id: None,
                            reply: reply.map(str::to_owned),
                            created_at: UnixMillis(0),
                            resolved_at: None,
                        })
                        .collect(),
                    send_refusal: send_refusal.map(str::to_owned),
                },
            )),
        });
        model
    }

    #[test]
    fn a_task_at_the_gate_is_approved_once_its_comments_are_sent() {
        assert_eq!(reviewed(Vec::new(), &[], None).view().bar, None);
        let awaiting = [(TaskReviewState::Awaiting, None)];
        let mut model = reviewed(Vec::new(), &awaiting, None);
        let bar = model.view().bar;
        assert!(bar.is_some_and(|b| {
            b.state_label.as_deref() == Some("In review") && b.can_approve && !b.show_send
        }));
        let approve = model.input(TaskChangesInput::Approve);
        assert!(matches!(
            approve.as_slice(),
            [Effect::ApproveTaskReview { .. }]
        ));
        assert!(
            model.input(TaskChangesInput::Approve).is_empty(),
            "once is enough"
        );

        let draft = comment(TaskId::new_v7(), 1, ReviewSide::New, 9, "Why?");
        let mut model = reviewed(vec![draft], &awaiting, None);
        assert!(model.input(TaskChangesInput::Approve).is_empty());
        let task_id = model.task;
        let send = model.input(TaskChangesInput::Send);
        assert!(
            matches!(send.as_slice(), [Effect::SendTaskReview { task_id: id }] if Some(*id) == task_id)
        );
        // A refusal leaves the buttons as they were.
        let refused = model.update(Event::Sent {
            task_id: task_id.unwrap(),
            outcome: Err(ClientFailure::new(FailureKind::Other, "no")),
        });
        assert!(!refused.is_empty());
        assert!(model.view().bar.is_some_and(|b| b.can_send));
    }

    #[test]
    fn the_daemons_reason_not_to_send_and_the_agents_answer_are_shown() {
        let draft = comment(TaskId::new_v7(), 1, ReviewSide::New, 9, "Why?");
        let addressed = [(TaskReviewState::Addressed, Some("Renamed it."))];
        let mut model = reviewed(vec![draft], &addressed, Some("The run is finishing."));
        let bar = model.view().bar.unwrap();
        assert_eq!(bar.reply.as_deref(), Some("Renamed it."));
        assert_eq!(bar.send_label, "Send 1 comment");
        assert!(bar.show_send && !bar.can_send && !bar.show_approve);
        assert_eq!(
            bar.send_disabled_reason.as_deref(),
            Some("The run is finishing.")
        );
        assert!(model.input(TaskChangesInput::Send).is_empty());
    }

    #[test]
    fn a_script_sees_the_answer_with_and_without_the_gate() {
        use TaskReviewState::{Addressed, Awaiting, ChangesRequested};

        let met = |rounds: &[(TaskReviewState, Option<&str>)], wanted| {
            review_state_met(&reviewed(Vec::new(), rounds, None).view(), wanted)
        };
        let answered = (Addressed, Some("Renamed it."));

        let ungated = [answered];
        assert!(met(&ungated, ReviewState::Addressed));
        assert!(!met(&ungated, ReviewState::Awaiting));

        // The daemon answers the round and opens the next one in a single write.
        let gated = [answered, (Awaiting, None)];
        assert!(met(&gated, ReviewState::Addressed));
        assert!(met(&gated, ReviewState::Awaiting));

        let asked_again = [answered, (ChangesRequested, None)];
        assert!(met(&asked_again, ReviewState::Requested));
        assert!(!met(&asked_again, ReviewState::Addressed));
        assert!(!met(&[(Awaiting, None)], ReviewState::Addressed));
    }
}
