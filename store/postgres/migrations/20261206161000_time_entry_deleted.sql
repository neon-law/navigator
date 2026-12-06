-- A lawyer deletes time they recorded by mistake, as long as it has not been billed (Waleed, 2026-12-05: lawyers keep
-- full control). The row stays, marked `deleted`, with a `deleted` audit event holding its whole before and after
-- state, so the history survives; every read leaves deleted entries out. The database keeps it narrow:
--   * only an unbilled entry; one drawn into a billing batch, invoiced or written off stays as it is;
--   * a delete changes the status and nothing else;
--   * a deleted entry is never changed again.
ALTER TABLE time_entry DROP CONSTRAINT time_entry_billing_status_check;
ALTER TABLE time_entry ADD CONSTRAINT time_entry_billing_status_check CHECK (billing_status IN ('unbilled', 'reserved', 'invoiced', 'written_off', 'deleted'));
ALTER TABLE time_entry DROP CONSTRAINT time_entry_status_evidence;
ALTER TABLE time_entry ADD CONSTRAINT time_entry_status_evidence CHECK ((billing_status IN ('unbilled', 'reserved', 'deleted') AND matter_invoice_id IS NULL AND written_off_reason IS NULL) OR (billing_status = 'invoiced' AND matter_invoice_id IS NOT NULL AND written_off_reason IS NULL) OR (billing_status = 'written_off' AND matter_invoice_id IS NULL AND written_off_reason IS NOT NULL));
ALTER TABLE time_entry_events DROP CONSTRAINT time_entry_events_event_kind_check;
ALTER TABLE time_entry_events ADD CONSTRAINT time_entry_events_event_kind_check CHECK (event_kind IN ('created', 'reserved', 'unreserved', 'invoiced', 'written_off', 'stage_changed', 'edited', 'deleted'));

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
        OR event_kind_value NOT IN ('reserved', 'unreserved', 'invoiced', 'written_off', 'stage_changed', 'edited', 'deleted')
    THEN
        RAISE EXCEPTION 'Time entry updates require an actor and audit event';
    END IF;
    IF OLD.billing_status = 'deleted' THEN
        RAISE EXCEPTION 'A deleted time entry is never changed again';
    END IF;
    IF (event_kind_value = 'deleted') <> (NEW.billing_status = 'deleted') THEN
        RAISE EXCEPTION 'Only a deleted audit event marks a time entry deleted';
    END IF;
    IF event_kind_value = 'deleted' THEN
        IF OLD.billing_status <> 'unbilled' THEN
            RAISE EXCEPTION 'Only an unbilled time entry can be deleted';
        END IF;
        IF (to_jsonb(NEW) - ARRAY['billing_status', 'updated_at']) IS DISTINCT FROM
           (to_jsonb(OLD) - ARRAY['billing_status', 'updated_at'])
        THEN
            RAISE EXCEPTION 'A delete changes only the status';
        END IF;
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
