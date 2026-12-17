-- A deleted pitch leaves its Tasks and their immutable events in audit storage.
-- Only deletion of the owning Project can detach the Tasks.
ALTER TABLE project_task DROP CONSTRAINT project_task_project_id_fkey;
ALTER TABLE project_task ALTER COLUMN project_id DROP NOT NULL;
ALTER TABLE project_task ADD CONSTRAINT project_task_project_id_fkey
    FOREIGN KEY (project_id) REFERENCES project(id) ON DELETE SET NULL;
ALTER TABLE project_task ADD CONSTRAINT project_task_detached_is_deleted
    CHECK (project_id IS NOT NULL OR (deleted_at IS NOT NULL AND assignee_id IS NULL));

CREATE OR REPLACE FUNCTION enforce_project_task_audit() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE actor_id UUID;
        event_kind_value TEXT;
BEGIN
    IF TG_OP = 'UPDATE' AND OLD.project_id IS NOT NULL AND NEW.project_id IS NULL
       AND current_setting('navigator.deleting_pitch', true) = OLD.project_id::text
       AND NOT EXISTS (SELECT FROM project WHERE id=OLD.project_id) THEN
        NEW.deleted_at := coalesce(OLD.deleted_at, now());
        NEW.assignee_id := NULL;
        RETURN NEW;
    END IF;
    IF TG_OP = 'DELETE' OR OLD.deleted_at IS NOT NULL OR OLD.project_id IS DISTINCT FROM NEW.project_id THEN
        RAISE EXCEPTION 'Deleted Project tasks are retained for audit';
    END IF;
    actor_id := nullif(current_setting('navigator.project_task_actor', true), '')::UUID;
    event_kind_value := current_setting('navigator.project_task_event_kind', true);
    IF actor_id IS NULL OR event_kind_value IS NULL
       OR event_kind_value NOT IN ('assignee_changed', 'state_changed', 'details_changed', 'deleted', 'resolution_recorded', 'blocker_noted')
       OR (NEW.deleted_at IS NOT NULL) <> (event_kind_value = 'deleted') THEN
        RAISE EXCEPTION 'Project task updates require an actor and matching audit event';
    END IF;
    INSERT INTO project_task_events(id,project_task_id,actor_person_id,event_kind,before_state,after_state,occurred_at,source)
    VALUES(gen_random_uuid(),NEW.id,actor_id,event_kind_value,to_jsonb(OLD),to_jsonb(NEW),now(),
           nullif(current_setting('navigator.project_task_source', true), ''));
    RETURN NEW;
END;
$$;
