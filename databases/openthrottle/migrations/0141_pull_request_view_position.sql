-- The order the user put the saved pull request views in (plan 01a2a1b0). Existing views keep
-- their creation order: the position starts as the row's rank by creation.
ALTER TABLE pull_request_views ADD COLUMN position INTEGER NOT NULL DEFAULT 0;

UPDATE pull_request_views SET position = (
    SELECT count(*) FROM pull_request_views AS earlier
    WHERE earlier.created_at < pull_request_views.created_at
       OR (earlier.created_at = pull_request_views.created_at AND earlier.id < pull_request_views.id)
);
