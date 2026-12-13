-- Scheduled captures use the same paired worker as rollout receipts. Only a
-- deployment scheduler can create a request without an operator.
ALTER TABLE archive_receipt DROP CONSTRAINT archive_receipt_phase_check;
ALTER TABLE archive_receipt ALTER COLUMN requested_by_person_id DROP NOT NULL;
ALTER TABLE archive_receipt ADD CONSTRAINT archive_receipt_requester_check CHECK (
    (phase IN ('pre', 'post') AND requested_by_person_id IS NOT NULL)
    OR (phase = 'scheduled' AND requested_by_person_id IS NULL)
);

-- A Slack delivery has its own lifecycle; the verified receipt stays immutable.
CREATE TABLE archive_receipt_slack_delivery (
    environment TEXT NOT NULL CHECK (environment IN ('staging', 'production')),
    generation_id UUID NOT NULL,
    archive_receipt_id UUID NOT NULL REFERENCES archive_receipt (id),
    queued_at TIMESTAMPTZ NOT NULL,
    delivered_at TIMESTAMPTZ,
    failed_at TIMESTAMPTZ,
    PRIMARY KEY (environment, generation_id),
    CHECK (delivered_at IS NULL OR failed_at IS NULL)
);

CREATE INDEX archive_receipt_slack_delivery_pending
    ON archive_receipt_slack_delivery (environment, queued_at, generation_id)
    WHERE delivered_at IS NULL AND failed_at IS NULL;

CREATE FUNCTION queue_archive_receipt_slack_delivery() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO archive_receipt_slack_delivery (environment, generation_id, archive_receipt_id, queued_at)
    VALUES (NEW.environment, NEW.generation_id, NEW.id, NEW.completed_at)
    ON CONFLICT (environment, generation_id) DO NOTHING;
    RETURN NEW;
END;
$$;

CREATE TRIGGER archive_receipt_slack_delivery_on_verification
    AFTER UPDATE OF state ON archive_receipt FOR EACH ROW WHEN (NEW.state = 'verified')
    EXECUTE FUNCTION queue_archive_receipt_slack_delivery();
