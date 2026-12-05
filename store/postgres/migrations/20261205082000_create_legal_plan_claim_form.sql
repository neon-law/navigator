-- Firm-private, immutable blank and mapping versions. An older version remains readable by ID.
CREATE TABLE legal_plan_claim_form (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    legal_plan_id UUID NOT NULL REFERENCES legal_plan(id) ON DELETE CASCADE,
    provider_version TEXT NOT NULL CHECK (length(provider_version) BETWEEN 1 AND 120),
    sha256 TEXT NOT NULL CHECK (sha256 ~ '^[0-9a-f]{64}$'),
    blank_pdf BYTEA NOT NULL CHECK (octet_length(blank_pdf) BETWEEN 1 AND 1048576),
    field_mapping JSONB NOT NULL CHECK (jsonb_typeof(field_mapping) = 'array'),
    active BOOLEAN NOT NULL,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (legal_plan_id, provider_version)
);

CREATE UNIQUE INDEX legal_plan_claim_form_active ON legal_plan_claim_form (legal_plan_id) WHERE active;
