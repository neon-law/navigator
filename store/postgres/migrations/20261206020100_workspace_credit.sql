-- Workspace Credit: a Project's prepaid balance for Matter Workspace usage, in
-- integer USD micros. Movements are append-only; the balance is their sum.
-- A top-up, debit, or refund also moves client money in trust (store::trust);
-- a reservation and its release only hold available balance and never do.
CREATE TABLE workspace_credit_movement (
    id UUID PRIMARY KEY,
    project_id UUID NOT NULL REFERENCES project (id),
    kind TEXT NOT NULL CHECK (kind IN ('top_up', 'reservation', 'release', 'debit', 'refund', 'adjustment')),
    amount_micros BIGINT NOT NULL CHECK (amount_micros >= 0 OR kind = 'adjustment'),
    idempotency_key TEXT NOT NULL,
    reservation_id UUID REFERENCES workspace_credit_movement (id),
    expires_at TIMESTAMPTZ,
    trust_cents BIGINT NOT NULL DEFAULT 0,
    inserted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (project_id, kind, idempotency_key),
    CHECK ((kind = 'reservation') = (expires_at IS NOT NULL))
);
CREATE INDEX workspace_credit_movement_project ON workspace_credit_movement (project_id, id);
CREATE UNIQUE INDEX workspace_credit_movement_settles_once ON workspace_credit_movement (reservation_id) WHERE reservation_id IS NOT NULL;
