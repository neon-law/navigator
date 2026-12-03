-- A lawyer reviews their time before it is invoiced and corrects it: fewer hours on a task than was reasonable to
-- bill, a wrong date, a clearer description (Waleed, 2026-12-02). `edited` journals that change like every other,
-- with the entry's whole before and after state, and the database itself keeps it narrow:
--   * only an unbilled entry; one drawn into a billing batch, invoiced or written off stays as it is;
--   * only the date, minutes, description, activity and billable flag; never the matter, the attorney, the source,
--     the stage or the status;
--   * the rate stays the one the entry was saved at, except that an entry turned billable takes a rate then;
--   * an edit must change something.
ALTER TABLE time_entry_events DROP CONSTRAINT time_entry_events_event_kind_check;
ALTER TABLE time_entry_events ADD CONSTRAINT time_entry_events_event_kind_check CHECK (event_kind IN ('created', 'reserved', 'unreserved', 'invoiced', 'written_off', 'stage_changed', 'edited'));

CREATE OR REPLACE FUNCTION enforce_time_entry_audit() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE
    actor_id UUID;
    event_kind_value TEXT;
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'Time entries are retained; a write-off, never a delete';
    END IF;
    actor_id := nullif(current_setting('navigator.time_entry_actor', true), '')::UUID;
    event_kind_value := current_setting('navigator.time_entry_event_kind', true);
    IF actor_id IS NULL
        OR event_kind_value NOT IN ('reserved', 'unreserved', 'invoiced', 'written_off', 'stage_changed', 'edited')
    THEN
        RAISE EXCEPTION 'Time entry updates require an actor and audit event';
    END IF;
    IF event_kind_value = 'stage_changed' AND OLD.stage IS NOT DISTINCT FROM NEW.stage THEN
        RAISE EXCEPTION 'A stage_changed audit event requires a stage change';
    END IF;
    IF event_kind_value = 'edited' THEN
        IF OLD.billing_status <> 'unbilled' OR NEW.billing_status <> 'unbilled' THEN
            RAISE EXCEPTION 'Only an unbilled time entry can be edited';
        END IF;
        IF NEW.project_id IS DISTINCT FROM OLD.project_id
            OR NEW.attorney_id IS DISTINCT FROM OLD.attorney_id
            OR NEW.source IS DISTINCT FROM OLD.source
            OR NEW.stage IS DISTINCT FROM OLD.stage
            OR NEW.matter_invoice_id IS DISTINCT FROM OLD.matter_invoice_id
            OR NEW.written_off_reason IS DISTINCT FROM OLD.written_off_reason
            OR NEW.inserted_at IS DISTINCT FROM OLD.inserted_at
        THEN
            RAISE EXCEPTION 'An edit changes only the date, minutes, description, activity and billable flag';
        END IF;
        IF NEW.rate_cents_per_hour IS DISTINCT FROM OLD.rate_cents_per_hour
            AND NOT (NEW.billable AND NOT OLD.billable)
        THEN
            RAISE EXCEPTION 'An edited entry keeps the rate it was saved at';
        END IF;
        IF NEW.performed_on IS NOT DISTINCT FROM OLD.performed_on
            AND NEW.minutes IS NOT DISTINCT FROM OLD.minutes
            AND NEW.description IS NOT DISTINCT FROM OLD.description
            AND NEW.activity IS NOT DISTINCT FROM OLD.activity
            AND NEW.billable IS NOT DISTINCT FROM OLD.billable
        THEN
            RAISE EXCEPTION 'An edited audit event requires a change';
        END IF;
    END IF;
    INSERT INTO time_entry_events(id,time_entry_id,actor_person_id,event_kind,before_state,after_state,occurred_at)
    VALUES(gen_random_uuid(),NEW.id,actor_id,event_kind_value,to_jsonb(OLD),to_jsonb(NEW),now());
    RETURN NEW;
END;
$$;
