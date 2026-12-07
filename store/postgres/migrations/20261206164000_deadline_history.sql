-- Every change to a deadline is kept, so its drawer can show its history and a deleted deadline keeps its record
-- (Waleed, 2026-12-05). A trigger records each insert and each change to what a lawyer sees: the title, the
-- description, the date, the status, the kind and the owner. The writer may name itself in the transaction setting
-- `navigator.actor` (a person id) and where the change came from in `navigator.change_source` ("google" for an edit
-- made in Google Calendar); both are optional.
CREATE TABLE project_deadline_events (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    deadline_id UUID NOT NULL REFERENCES project_deadlines(id) ON DELETE CASCADE,
    actor_person_id UUID,
    source TEXT,
    before_state JSONB,
    after_state JSONB NOT NULL,
    occurred_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX project_deadline_events_deadline_time ON project_deadline_events (deadline_id, occurred_at, id);

CREATE FUNCTION record_deadline_event() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE after_value JSONB;
        before_value JSONB;
BEGIN
    after_value := jsonb_build_object('title', NEW.title, 'description', NEW.description, 'due_at', NEW.due_at, 'due_on', NEW.due_on, 'status', NEW.status, 'category', NEW.category, 'owner_person_id', NEW.owner_person_id, 'hearing', NEW.hearing);
    IF TG_OP = 'UPDATE' THEN
        before_value := jsonb_build_object('title', OLD.title, 'description', OLD.description, 'due_at', OLD.due_at, 'due_on', OLD.due_on, 'status', OLD.status, 'category', OLD.category, 'owner_person_id', OLD.owner_person_id, 'hearing', OLD.hearing);
        IF before_value = after_value THEN
            RETURN NEW;
        END IF;
    END IF;
    INSERT INTO project_deadline_events (deadline_id, actor_person_id, source, before_state, after_state)
    VALUES (NEW.id, nullif(current_setting('navigator.actor', true), '')::UUID, nullif(current_setting('navigator.change_source', true), ''), before_value, after_value);
    RETURN NEW;
END;
$$;

CREATE TRIGGER record_deadline_event
AFTER INSERT OR UPDATE ON project_deadlines
FOR EACH ROW EXECUTE FUNCTION record_deadline_event();
