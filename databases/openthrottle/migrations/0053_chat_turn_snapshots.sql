-- Per-repository snapshots taken at each chat turn start, and what `chat.rewind` leaves behind
-- (OT plan a2a61f62, decisions 16 to 19).
--
-- At every turn start otd snapshots each target repository (and each initialised submodule inside
-- one) as a commit under `refs/openthrottle/snapshots/<chat>/<turn>`: tracked changes plus
-- untracked files. A row here records one such snapshot, so a rewind knows the set of repositories
-- a turn captured and where each stood. The last 50 turns' rows per chat are kept; the rows and
-- the refs go with the chat's worktrees.
--
-- `turn_id`: the turn the snapshot was taken before. For a rewind it is the marker turn the
-- rewind added, whose rows are the state just before that rewind (rewinding to the marker undoes
-- it).
-- `checkout_id`: the registered checkout at `path`; NULL for a submodule that is not registered.
-- `path`: the working tree's path, the refs' repository.
-- `ref_name`: the full ref holding `commit_sha`.
-- `head_sha`, `branch`: where HEAD stood; NULL for a repository with no commits, and NULL branch
-- for a detached HEAD.
--
-- `chat_turns.kind`: `prompt` for a user's turn; `rewind_marker` for the settled, job-less turn
-- `chat.rewind` appends to say what it did (the transcript is never edited).
--
-- `chat_prompt_notes`: a one-time note put ahead of the chat's next agent prompt, so it survives
-- a restart (the rewind's "re-read files before editing"). The next turn start takes it.

ALTER TABLE chat_turns ADD COLUMN kind TEXT NOT NULL DEFAULT 'prompt'
    CHECK (kind IN ('prompt', 'rewind_marker'));

CREATE TABLE chat_turn_snapshots (
    turn_id       TEXT    NOT NULL REFERENCES chat_turns (id) ON DELETE CASCADE,
    chat_id       TEXT    NOT NULL REFERENCES chats (id) ON DELETE CASCADE,
    checkout_id   TEXT,
    repository_id TEXT    NOT NULL,
    path          TEXT    NOT NULL,
    ref_name      TEXT    NOT NULL,
    commit_sha    TEXT    NOT NULL,
    head_sha      TEXT,
    branch        TEXT,
    created_at    INTEGER NOT NULL,
    PRIMARY KEY (turn_id, path)
) STRICT;

-- A chat's snapshots, newest first (pruning, outside-change detection).
CREATE INDEX chat_turn_snapshots_by_chat ON chat_turn_snapshots (chat_id, created_at DESC);
-- Cleanup by working tree.
CREATE INDEX chat_turn_snapshots_by_path ON chat_turn_snapshots (path);

CREATE TABLE chat_prompt_notes (
    chat_id    TEXT    PRIMARY KEY NOT NULL REFERENCES chats (id) ON DELETE CASCADE,
    note       TEXT    NOT NULL,
    created_at INTEGER NOT NULL
) STRICT;
