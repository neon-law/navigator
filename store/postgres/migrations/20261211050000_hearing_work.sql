ALTER TABLE project_deadlines
    ADD COLUMN hearing_work JSONB NOT NULL DEFAULT '{}';
