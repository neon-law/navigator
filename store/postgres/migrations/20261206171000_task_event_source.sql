-- Where a task change came from when it was not made in Navigator: 'google' for a date or title a lawyer changed on
-- the task's event in Google Calendar (Waleed, 2026-12-05). The writer sets navigator.project_task_source.
ALTER TABLE project_task_events ADD COLUMN source TEXT CHECK (source IN ('google'));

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
       OR event_kind_value NOT IN ('assignee_changed', 'state_changed', 'details_changed', 'deleted')
       OR (NEW.deleted_at IS NOT NULL) <> (event_kind_value = 'deleted') THEN
        RAISE EXCEPTION 'Project task updates require an actor and matching audit event';
    END IF;
    INSERT INTO project_task_events(id,project_task_id,actor_person_id,event_kind,before_state,after_state,occurred_at,source)
    VALUES(gen_random_uuid(),NEW.id,actor_id,event_kind_value,to_jsonb(OLD),to_jsonb(NEW),now(),
           nullif(current_setting('navigator.project_task_source', true), ''));
    RETURN NEW;
END;
$$;
