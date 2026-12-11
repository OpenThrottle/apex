-- The job that summarizes a thread item (plan 3ec070a7).

-- The job whose result the item waits for; NULL when none, or when it was cancelled or overtaken by
-- an edit, which is how the job learns to stop. Whether it still runs is the job row's to say.
ALTER TABLE project_context_items ADD COLUMN summary_job_id TEXT CHECK (length(summary_job_id) = 36);
-- Why the last job failed; NULL once another starts or the summary is edited.
ALTER TABLE project_context_items ADD COLUMN summary_error TEXT;
