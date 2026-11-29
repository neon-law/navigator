-- Existing completed rows have no verified completion instant.
ALTER TABLE project_deadlines ADD COLUMN completed_at TIMESTAMPTZ;

CREATE FUNCTION record_deadline_completion() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.status <> 'complete' THEN
        NEW.completed_at := NULL;
    ELSIF TG_OP = 'INSERT' OR OLD.status IS DISTINCT FROM NEW.status THEN
        NEW.completed_at := statement_timestamp();
    ELSE
        NEW.completed_at := OLD.completed_at;
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER record_deadline_completion
BEFORE INSERT OR UPDATE OF status ON project_deadlines
FOR EACH ROW EXECUTE FUNCTION record_deadline_completion();
