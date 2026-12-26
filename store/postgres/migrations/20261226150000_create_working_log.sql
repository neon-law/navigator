-- Append-only, firm-internal session log per Project, read newest first.
CREATE TABLE working_log (
    id UUID PRIMARY KEY,
    sequence BIGINT GENERATED ALWAYS AS IDENTITY NOT NULL,
    project_id UUID NOT NULL REFERENCES project(id),
    author_person_id UUID REFERENCES person(id),
    body TEXT NOT NULL CHECK (length(btrim(body)) > 0),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
CREATE INDEX working_log_project_order ON working_log (project_id, created_at DESC, sequence DESC);

CREATE FUNCTION reject_working_log_mutation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'UPDATE'
       AND NEW.id IS NOT DISTINCT FROM OLD.id
       AND NEW.sequence IS NOT DISTINCT FROM OLD.sequence
       AND NEW.project_id IS NOT DISTINCT FROM OLD.project_id
       AND NEW.body IS NOT DISTINCT FROM OLD.body
       AND NEW.created_at IS NOT DISTINCT FROM OLD.created_at
       AND OLD.author_person_id IS NOT NULL
       AND NEW.author_person_id IS NOT NULL
       AND current_setting('navigator.merging_person', true) = OLD.author_person_id::text
    THEN
        RETURN NEW;
    END IF;
    RAISE EXCEPTION 'Working log entries are append-only and cannot be edited or deleted';
END;
$$;
CREATE TRIGGER working_log_immutable
    BEFORE UPDATE OR DELETE ON working_log
    FOR EACH ROW EXECUTE FUNCTION reject_working_log_mutation();
