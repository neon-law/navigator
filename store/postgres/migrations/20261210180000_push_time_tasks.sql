-- Preserve the exact cutoff for timed Project Tasks and the source of automated creation.
ALTER TABLE project_task ADD COLUMN due_at TIMESTAMPTZ;
ALTER TABLE project_task_events DROP CONSTRAINT project_task_events_source_check;
ALTER TABLE project_task_events ADD CONSTRAINT project_task_events_source_check CHECK (source IN ('google', 'forgejo'));

CREATE OR REPLACE FUNCTION record_project_task_creation() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE actor_id UUID;
BEGIN
    actor_id := nullif(current_setting('navigator.project_task_actor', true), '')::UUID;
    IF actor_id IS NULL OR current_setting('navigator.project_task_event_kind', true) IS DISTINCT FROM 'created' THEN
        RAISE EXCEPTION 'Project task creation requires an actor and audit event';
    END IF;
    INSERT INTO project_task_events(id,project_task_id,actor_person_id,event_kind,before_state,after_state,occurred_at,source)
    VALUES(gen_random_uuid(),NEW.id,actor_id,'created',NULL,to_jsonb(NEW),now(),
           nullif(current_setting('navigator.project_task_source', true), ''));
    RETURN NEW;
END;
$$;
