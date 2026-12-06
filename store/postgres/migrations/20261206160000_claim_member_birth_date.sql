-- A claim member's date of birth belongs to the Firm holding the case.
CREATE TABLE claim_member_birth_date (
    firm_id UUID NOT NULL REFERENCES firm(id),
    person_id UUID NOT NULL REFERENCES person(id),
    ciphertext BYTEA NOT NULL,
    wrapped_key BYTEA NOT NULL,
    key_version TEXT NOT NULL,
    recorded_by UUID NOT NULL REFERENCES person(id),
    recorded_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp(),
    PRIMARY KEY (firm_id, person_id)
);
