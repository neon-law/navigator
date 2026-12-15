-- A court-filing Deadline completed by an accepted e-filing names that filing. The due date, court zone and authority
-- stay as they were; `completed_at` keeps the completion time, and reopening clears both.
ALTER TABLE project_deadlines ADD COLUMN satisfied_by_efiling_id UUID REFERENCES efiling_transactions(id);
CREATE OR REPLACE FUNCTION record_deadline_completion() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.status <> 'complete' THEN
        NEW.completed_at := NULL;
        NEW.satisfied_by_efiling_id := NULL;
    ELSIF TG_OP = 'INSERT' OR OLD.status IS DISTINCT FROM NEW.status THEN
        NEW.completed_at := statement_timestamp();
    ELSE
        NEW.completed_at := OLD.completed_at;
    END IF;
    RETURN NEW;
END;
$$;
