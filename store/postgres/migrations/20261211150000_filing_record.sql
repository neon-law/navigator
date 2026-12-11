-- The filing record of the paper a Deadline or Task tracks: its e-filing system, the court's filing code, and the
-- court-filing Agent Skill. Rust validates the vocabulary, so registering a system needs no migration.
ALTER TABLE project_deadlines ADD COLUMN filing JSONB CHECK (filing IS NULL OR jsonb_typeof(filing) = 'object');
ALTER TABLE project_task ADD COLUMN filing JSONB CHECK (filing IS NULL OR jsonb_typeof(filing) = 'object');
