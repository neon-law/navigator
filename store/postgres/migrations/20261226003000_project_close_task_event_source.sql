ALTER TABLE project_task_events DROP CONSTRAINT project_task_events_source_check;
ALTER TABLE project_task_events ADD CONSTRAINT project_task_events_source_check
    CHECK (source IN ('google', 'forgejo', 'project_close'));
