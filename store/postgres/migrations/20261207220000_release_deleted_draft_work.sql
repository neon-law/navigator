-- A Stripe draft that was never sent can be deleted (Waleed, 2026-12-07): it is deleted in Stripe, the matter
-- invoice is voided with the reason, and the time and expenses drafted onto it return to unbilled, so the next
-- invoice can bill them. Only a `released` audit event moves invoiced work back to unbilled, and it changes nothing
-- but the status and the invoice link. A sent invoice never releases its work.
ALTER TABLE time_entry_events DROP CONSTRAINT time_entry_events_event_kind_check;
ALTER TABLE time_entry_events ADD CONSTRAINT time_entry_events_event_kind_check CHECK (event_kind IN ('created', 'reserved', 'unreserved', 'invoiced', 'written_off', 'stage_changed', 'edited', 'deleted', 'released'));
ALTER TABLE project_cost_events DROP CONSTRAINT project_cost_events_event_kind_check;
ALTER TABLE project_cost_events ADD CONSTRAINT project_cost_events_event_kind_check CHECK (event_kind IN ('created', 'amount_confirmed', 'reserved', 'unreserved', 'invoice_linked', 'resolved', 'deleted', 'released'));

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
        OR event_kind_value NOT IN ('reserved', 'unreserved', 'invoiced', 'written_off', 'stage_changed', 'edited', 'deleted', 'released')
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
    IF (event_kind_value = 'released') <> (OLD.billing_status = 'invoiced' AND NEW.billing_status = 'unbilled') THEN
        RAISE EXCEPTION 'Only a released audit event returns invoiced time to unbilled';
    END IF;
    IF event_kind_value = 'released' AND (NEW.matter_invoice_id IS NOT NULL OR
        (to_jsonb(NEW) - ARRAY['billing_status', 'matter_invoice_id', 'updated_at']) IS DISTINCT FROM
        (to_jsonb(OLD) - ARRAY['billing_status', 'matter_invoice_id', 'updated_at']))
    THEN
        RAISE EXCEPTION 'A release changes only the status and the invoice';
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

CREATE OR REPLACE FUNCTION enforce_project_cost_audit() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE actor_id UUID;
        event_kind_value TEXT;
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'Project costs are retained; resolve or mark a cost deleted instead of deleting it';
    END IF;
    actor_id := nullif(current_setting('navigator.project_cost_actor', true), '')::UUID;
    event_kind_value := current_setting('navigator.project_cost_event_kind', true);
    IF actor_id IS NULL OR event_kind_value NOT IN ('amount_confirmed', 'reserved', 'unreserved', 'invoice_linked', 'resolved', 'deleted', 'released') THEN
        RAISE EXCEPTION 'Project cost updates require an actor and audit event';
    END IF;
    IF OLD.billing_status = 'deleted' THEN
        RAISE EXCEPTION 'A deleted Project cost is never changed again';
    END IF;
    IF (event_kind_value = 'deleted') <> (NEW.billing_status = 'deleted') THEN
        RAISE EXCEPTION 'Only a deleted audit event marks a Project cost deleted';
    END IF;
    IF event_kind_value = 'deleted' THEN
        IF OLD.billing_status NOT IN ('unbilled', 'resolved') THEN
            RAISE EXCEPTION 'Only an unbilled or resolved Project cost can be deleted';
        END IF;
        IF (to_jsonb(NEW) - ARRAY['billing_status', 'updated_at']) IS DISTINCT FROM
           (to_jsonb(OLD) - ARRAY['billing_status', 'updated_at'])
        THEN
            RAISE EXCEPTION 'A delete changes only the status';
        END IF;
    END IF;
    IF (event_kind_value = 'released') <> (OLD.billing_status = 'invoiced' AND NEW.billing_status = 'unbilled') THEN
        RAISE EXCEPTION 'Only a released audit event returns an invoiced cost to unbilled';
    END IF;
    IF event_kind_value = 'released' AND (NEW.matter_invoice_id IS NOT NULL OR
        (to_jsonb(NEW) - ARRAY['billing_status', 'matter_invoice_id', 'updated_at']) IS DISTINCT FROM
        (to_jsonb(OLD) - ARRAY['billing_status', 'matter_invoice_id', 'updated_at']))
    THEN
        RAISE EXCEPTION 'A release changes only the status and the invoice';
    END IF;
    INSERT INTO project_cost_events(id,project_cost_id,actor_person_id,event_kind,before_state,after_state,occurred_at)
    VALUES(gen_random_uuid(),NEW.id,actor_id,event_kind_value,to_jsonb(OLD),
        to_jsonb(NEW) || CASE WHEN nullif(current_setting('navigator.project_cost_event_detail', true), '') IS NOT NULL
            THEN jsonb_build_object('reason',current_setting('navigator.project_cost_event_detail', true))
            ELSE '{}'::jsonb END,now());
    RETURN NEW;
END;
$$;
