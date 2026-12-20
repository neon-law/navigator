-- Retain the identities at the time of the action. Person merges do not rewrite this history.
CREATE TABLE claim_member_birth_date_event (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    firm_id UUID NOT NULL,
    person_id UUID NOT NULL,
    actor_person_id UUID NOT NULL,
    event_kind TEXT NOT NULL CHECK (event_kind IN ('recorded', 'replaced')),
    occurred_at TIMESTAMPTZ NOT NULL
);

CREATE INDEX claim_member_birth_date_event_history
    ON claim_member_birth_date_event (firm_id, person_id, occurred_at, id);

CREATE FUNCTION reject_claim_member_birth_date_event_mutation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'Claim Member Birth Date Events are immutable';
END;
$$;

CREATE TRIGGER claim_member_birth_date_event_immutable
    BEFORE UPDATE OR DELETE ON claim_member_birth_date_event
    FOR EACH ROW EXECUTE FUNCTION reject_claim_member_birth_date_event_mutation();
