-- Claim drafts have a human download door and no generic Asset storage key.
CREATE TABLE restricted_legal_plan_claim_draft (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    request_id UUID NOT NULL,
    claim_id UUID NOT NULL REFERENCES legal_plan_claim(id),
    form_id UUID NOT NULL REFERENCES legal_plan_claim_form(id),
    project_id UUID NOT NULL REFERENCES project(id),
    firm_id UUID NOT NULL REFERENCES firm(id),
    member_id UUID NOT NULL REFERENCES person(id),
    ciphertext BYTEA NOT NULL,
    wrapped_key BYTEA NOT NULL,
    key_version TEXT NOT NULL,
    missing_fields TEXT[] NOT NULL,
    recorded_by UUID NOT NULL REFERENCES person(id),
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    UNIQUE (claim_id, request_id)
);
