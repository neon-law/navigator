-- ENG-1530 closeout cascade. A retired Task keeps its workflow state, gains a
-- receipt row and a `retired` audit event, and leaves every active list
-- through the existing soft delete. One receipt row per Task; a Task retired
-- again after a reopen updates its receipt with the new closeout.
CREATE TABLE project_task_dispositions (
    id UUID PRIMARY KEY,
    project_id UUID NOT NULL REFERENCES project(id),
    task_id UUID NOT NULL UNIQUE REFERENCES project_task(id),
    decision TEXT NOT NULL CHECK (decision IN ('retired', 'kept_completed')),
    closeout_reason TEXT,
    decided_by UUID NOT NULL REFERENCES person(id),
    decided_at TIMESTAMPTZ NOT NULL,
    closeout_id UUID NOT NULL
);
CREATE INDEX project_task_dispositions_closeout ON project_task_dispositions (closeout_id);
CREATE INDEX project_task_dispositions_project ON project_task_dispositions (project_id);

ALTER TABLE project_task_events DROP CONSTRAINT project_task_events_event_kind_check;
ALTER TABLE project_task_events ADD CONSTRAINT project_task_events_event_kind_check CHECK (event_kind IN ('created', 'assignee_changed', 'state_changed', 'details_changed', 'deleted', 'retired'));

CREATE OR REPLACE FUNCTION enforce_project_task_audit() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE actor_id UUID;
        event_kind_value TEXT;
BEGIN
    IF TG_OP = 'DELETE' OR OLD.deleted_at IS NOT NULL THEN
        RAISE EXCEPTION 'Deleted Project tasks are retained for audit';
    END IF;
    actor_id := nullif(current_setting('navigator.project_task_actor', true), '')::UUID;
    event_kind_value := current_setting('navigator.project_task_event_kind', true);
    IF actor_id IS NULL OR event_kind_value IS NULL
       OR event_kind_value NOT IN ('assignee_changed', 'state_changed', 'details_changed', 'deleted', 'retired')
       OR (NEW.deleted_at IS NOT NULL) <> (event_kind_value IN ('deleted', 'retired')) THEN
        RAISE EXCEPTION 'Project task updates require an actor and matching audit event';
    END IF;
    INSERT INTO project_task_events(id,project_task_id,actor_person_id,event_kind,before_state,after_state,occurred_at,source)
    VALUES(gen_random_uuid(),NEW.id,actor_id,event_kind_value,to_jsonb(OLD),to_jsonb(NEW),now(),
           nullif(current_setting('navigator.project_task_source', true), ''));
    RETURN NEW;
END;
$$;
