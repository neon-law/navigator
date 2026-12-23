-- A deadline's history records a change to what it rests on too, now that a lawyer edits it in the drawer.
CREATE OR REPLACE FUNCTION record_deadline_event() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE after_value JSONB;
        before_value JSONB;
BEGIN
    after_value := jsonb_build_object('title', NEW.title, 'description', NEW.description, 'due_at', NEW.due_at, 'due_on', NEW.due_on, 'status', NEW.status, 'category', NEW.category, 'owner_person_id', NEW.owner_person_id, 'hearing', NEW.hearing, 'effort_minutes', NEW.effort_minutes, 'authority_kind', NEW.authority_kind, 'authority', NEW.authority);
    IF TG_OP = 'UPDATE' THEN
        before_value := jsonb_build_object('title', OLD.title, 'description', OLD.description, 'due_at', OLD.due_at, 'due_on', OLD.due_on, 'status', OLD.status, 'category', OLD.category, 'owner_person_id', OLD.owner_person_id, 'hearing', OLD.hearing, 'effort_minutes', OLD.effort_minutes, 'authority_kind', OLD.authority_kind, 'authority', OLD.authority);
        IF before_value = after_value THEN
            RETURN NEW;
        END IF;
    END IF;
    INSERT INTO project_deadline_events (deadline_id, actor_person_id, source, before_state, after_state)
    VALUES (NEW.id, nullif(current_setting('navigator.actor', true), '')::UUID, nullif(current_setting('navigator.change_source', true), ''), before_value, after_value);
    RETURN NEW;
END;
$$;
