-- A lawyer's correction of a filed Communication's direction keeps the row's earlier values, the actor, and the reason.
CREATE TABLE communication_correction (
    id UUID PRIMARY KEY,
    communication_id UUID NOT NULL REFERENCES communication(id) ON DELETE CASCADE,
    actor_person_id UUID NOT NULL REFERENCES person(id),
    reason TEXT NOT NULL CHECK (length(btrim(reason)) BETWEEN 1 AND 2000),
    before_state JSONB NOT NULL,
    after_state JSONB NOT NULL,
    occurred_at TIMESTAMPTZ NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX communication_correction_communication_time
    ON communication_correction (communication_id, occurred_at, id);
