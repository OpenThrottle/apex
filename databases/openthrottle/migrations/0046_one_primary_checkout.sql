-- A repository has at most one primary checkout (plan 01a239ed): plan runs and chats take the
-- first primary they find, so a second one made them pick a folder at random. Publish's merge used
-- to leave two (it now keeps one, ot-store `set_repository_remote`).
--
-- Repair first: where a repository has more than one primary, keep the oldest (`created_at`, then
-- `id`) and take the rest out of the registry. Their folders are untouched, and runs linked to them
-- keep their path and lose the link (`plan_runs.checkout_id` is ON DELETE SET NULL).

DELETE FROM repository_checkouts
WHERE kind = 'primary'
  AND EXISTS (
      SELECT 1 FROM repository_checkouts older
      WHERE older.repository_id = repository_checkouts.repository_id
        AND older.kind = 'primary'
        AND (older.created_at < repository_checkouts.created_at
             OR (older.created_at = repository_checkouts.created_at
                 AND older.id < repository_checkouts.id))
  );

CREATE UNIQUE INDEX repository_checkouts_one_primary
    ON repository_checkouts (repository_id) WHERE kind = 'primary';
