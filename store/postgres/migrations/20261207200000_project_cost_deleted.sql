-- A lawyer deletes an expense that should not be billed, as long as it has not been invoiced (Waleed, 2026-12-07:
-- lawyers keep full control). It mirrors a deleted time entry: the row stays, marked `deleted`, with a `deleted` audit
-- event holding its whole before and after state, and every read leaves it out. An unbilled or resolved expense can be
-- deleted; one drawn into a billing batch or invoiced stays as it is. Deleting frees the receipt: one receipt supports
-- one live expense, so the receipt can record its expense again.
ALTER TABLE project_costs DROP CONSTRAINT project_costs_billing_status_check;
ALTER TABLE project_costs ADD CONSTRAINT project_costs_billing_status_check CHECK (billing_status IN ('unbilled', 'reserved', 'invoiced', 'resolved', 'deleted'));
ALTER TABLE project_cost_events DROP CONSTRAINT project_cost_events_event_kind_check;
ALTER TABLE project_cost_events ADD CONSTRAINT project_cost_events_event_kind_check CHECK (event_kind IN ('created', 'amount_confirmed', 'reserved', 'unreserved', 'invoice_linked', 'resolved', 'deleted'));

ALTER TABLE project_costs DROP CONSTRAINT project_costs_project_id_receipt_document_id_key;
CREATE UNIQUE INDEX project_costs_project_id_receipt_document_id_key
    ON project_costs (project_id, receipt_document_id) WHERE billing_status <> 'deleted';
ALTER TABLE project_costs DROP CONSTRAINT project_costs_project_id_idempotency_key_key;
CREATE UNIQUE INDEX project_costs_project_id_idempotency_key_key
    ON project_costs (project_id, idempotency_key) WHERE billing_status <> 'deleted';

CREATE OR REPLACE FUNCTION enforce_project_cost_audit() RETURNS trigger LANGUAGE plpgsql AS $$
DECLARE actor_id UUID;
        event_kind_value TEXT;
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'Project costs are retained; resolve or mark a cost deleted instead of deleting it';
    END IF;
    actor_id := nullif(current_setting('navigator.project_cost_actor', true), '')::UUID;
    event_kind_value := current_setting('navigator.project_cost_event_kind', true);
    IF actor_id IS NULL OR event_kind_value NOT IN ('amount_confirmed', 'reserved', 'unreserved', 'invoice_linked', 'resolved', 'deleted') THEN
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
    INSERT INTO project_cost_events(id,project_cost_id,actor_person_id,event_kind,before_state,after_state,occurred_at)
    VALUES(gen_random_uuid(),NEW.id,actor_id,event_kind_value,to_jsonb(OLD),
        to_jsonb(NEW) || CASE WHEN nullif(current_setting('navigator.project_cost_event_detail', true), '') IS NOT NULL
            THEN jsonb_build_object('reason',current_setting('navigator.project_cost_event_detail', true))
            ELSE '{}'::jsonb END,now());
    RETURN NEW;
END;
$$;
