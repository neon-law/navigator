ALTER TABLE project_deadlines ADD COLUMN task_disposition JSONB;
ALTER TABLE project_deadlines ADD CONSTRAINT deadline_task_disposition_cancelled CHECK (task_disposition IS NULL OR (status = 'cancelled' AND jsonb_typeof(task_disposition) = 'object'));
