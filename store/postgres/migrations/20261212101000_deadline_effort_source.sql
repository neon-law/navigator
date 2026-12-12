ALTER TABLE project_deadlines ADD COLUMN effort_source TEXT CHECK (effort_source IN ('category_default', 'entered', 'reviewed'));
