-- Why the last fetch of a URL context item failed (plan 01a26736), so that a failed first fetch
-- shows on the item rather than only in otd's log. A successful fetch, or a new URL, clears it.
ALTER TABLE project_context_items ADD COLUMN fetch_error TEXT
    CHECK (fetch_error IS NULL OR source = 'url');
