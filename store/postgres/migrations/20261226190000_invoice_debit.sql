-- A bank debit takes days to clear, and Stripe credits the invoice only once it does. This row is the debit's
-- state machine: clearing, then cleared or failed. It never counts as money received.
CREATE TABLE invoice_debit (
    charge_id TEXT PRIMARY KEY CHECK (charge_id ~ '^(ch|py)_[A-Za-z0-9_]+$'),
    invoice_id UUID NOT NULL REFERENCES matter_invoice(id),
    amount_cents BIGINT NOT NULL CHECK (amount_cents > 0),
    state TEXT NOT NULL CHECK (state IN ('clearing', 'cleared', 'failed')),
    started_at TIMESTAMPTZ NOT NULL,
    settled_at TIMESTAMPTZ,
    CONSTRAINT invoice_debit_settled CHECK ((state = 'clearing') = (settled_at IS NULL))
);
CREATE INDEX invoice_debit_invoice ON invoice_debit (invoice_id);
