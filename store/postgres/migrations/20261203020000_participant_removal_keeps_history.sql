-- A person who leaves a matter keeps their history on it (Waleed, 2026-12-02). Until now four tables pinned their rows
-- to the person's participation on the matter with a composite foreign key, so anyone who had logged time, proposed
-- time, annotated work or been given a task could never be taken off the matter: the delete was refused. A former
-- employee stayed on every matter they had worked.
--
-- The rule those keys enforced holds where it matters, when the row is written: a time entry, proposal, annotation or
-- task assignment still names a person on the matter at that moment, checked by a trigger. Afterwards the person may
-- leave the matter; the row keeps naming them, now through a plain foreign key to `person`. Open tasks are unassigned
-- by the removal itself (store::participation::remove_participant), with an audit event.
ALTER TABLE time_entry DROP CONSTRAINT time_entry_project_id_attorney_id_fkey;
ALTER TABLE time_entry_proposal DROP CONSTRAINT time_entry_proposal_project_id_timekeeper_id_fkey;
ALTER TABLE billing_annotation DROP CONSTRAINT billing_annotation_project_id_attorney_id_fkey;
ALTER TABLE project_task DROP CONSTRAINT project_task_project_id_assignee_id_fkey;

ALTER TABLE time_entry ADD CONSTRAINT time_entry_attorney_id_fkey FOREIGN KEY (attorney_id) REFERENCES person(id);
ALTER TABLE time_entry_proposal ADD CONSTRAINT time_entry_proposal_timekeeper_id_fkey FOREIGN KEY (timekeeper_id) REFERENCES person(id);
ALTER TABLE project_task ADD CONSTRAINT project_task_assignee_id_fkey FOREIGN KEY (assignee_id) REFERENCES person(id);

-- TG_ARGV[0] names the person column. An update re-checks only when the matter or that person changes, so billing,
-- review and state changes on a departed person's rows still go through.
CREATE FUNCTION require_matter_participant() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    person_value UUID := (to_jsonb(NEW) ->> TG_ARGV[0])::UUID;
BEGIN
    IF person_value IS NULL THEN
        RETURN NEW;
    END IF;
    IF TG_OP = 'UPDATE'
        AND NEW.project_id IS NOT DISTINCT FROM OLD.project_id
        AND person_value IS NOT DISTINCT FROM (to_jsonb(OLD) ->> TG_ARGV[0])::UUID
    THEN
        RETURN NEW;
    END IF;
    IF NOT EXISTS (
        SELECT 1 FROM person_project_role WHERE project_id = NEW.project_id AND person_id = person_value
    ) THEN
        RAISE EXCEPTION 'The person must be on the matter' USING ERRCODE = 'foreign_key_violation';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER time_entry_requires_participant BEFORE INSERT OR UPDATE ON time_entry
    FOR EACH ROW EXECUTE FUNCTION require_matter_participant('attorney_id');
CREATE TRIGGER time_entry_proposal_requires_participant BEFORE INSERT OR UPDATE ON time_entry_proposal
    FOR EACH ROW EXECUTE FUNCTION require_matter_participant('timekeeper_id');
CREATE TRIGGER billing_annotation_requires_participant BEFORE INSERT OR UPDATE ON billing_annotation
    FOR EACH ROW EXECUTE FUNCTION require_matter_participant('attorney_id');
CREATE TRIGGER project_task_requires_participant BEFORE INSERT OR UPDATE ON project_task
    FOR EACH ROW EXECUTE FUNCTION require_matter_participant('assignee_id');
