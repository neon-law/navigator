CREATE TABLE conflict_check (
    id UUID PRIMARY KEY,
    firm_id UUID NOT NULL REFERENCES firm(id),
    actor_person_id UUID NOT NULL REFERENCES person(id),
    checked_at TIMESTAMPTZ NOT NULL,
    query JSONB NOT NULL,
    report JSONB NOT NULL
);

CREATE INDEX conflict_check_firm ON conflict_check (firm_id, checked_at DESC);
