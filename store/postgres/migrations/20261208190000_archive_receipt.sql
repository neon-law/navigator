-- Archive Receipts (docs/glossary/archive-receipt.md): one row per paired Iceberg capture requested around a fleet
-- rollout. A request is idempotent under (rollout_id, phase); a failed attempt stays as history and a retry opens
-- the next attempt. Verified and failed rows are immutable. The row carries aggregates and identities only; the
-- sealed capture report is kept for the archive worker's own retry and is never served.
CREATE TABLE archive_receipt (
    id UUID PRIMARY KEY,
    environment TEXT NOT NULL CHECK (environment IN ('staging', 'production')),
    release TEXT NOT NULL CHECK (release ~ '^[0-9]{1,4}\.[0-9]{1,4}\.[0-9]{1,4}(-rc\.[0-9]{1,4})?$'),
    rollout_id TEXT NOT NULL CHECK (rollout_id ~ '^[a-z0-9][a-z0-9._-]{2,95}$'),
    phase TEXT NOT NULL CHECK (phase IN ('pre', 'post')),
    attempt INTEGER NOT NULL CHECK (attempt >= 1),
    state TEXT NOT NULL CHECK (state IN ('pending', 'capturing', 'verified', 'failed')),
    requested_by_person_id UUID NOT NULL REFERENCES person (id),
    requested_at TIMESTAMPTZ NOT NULL,
    claimed_at TIMESTAMPTZ,
    sealed_report JSONB,
    generation_id UUID,
    inventory_sha256 TEXT CHECK (inventory_sha256 ~ '^[0-9a-f]{64}$'),
    navigator_cutoff_at TIMESTAMPTZ,
    forgejo_cutoff_at TIMESTAMPTZ,
    verified_at TIMESTAMPTZ,
    object_count BIGINT CHECK (object_count > 0),
    table_count BIGINT CHECK (table_count > 0),
    row_count BIGINT CHECK (row_count >= 0),
    verification_scope TEXT CHECK (verification_scope IN ('sealed_local', 'sealed_object_store', 'offsite')),
    failure TEXT CHECK (failure ~ '^[a-z_]{1,64}$'),
    completed_at TIMESTAMPTZ,
    UNIQUE (rollout_id, phase, attempt),
    CHECK ((state = 'verified') = (
        generation_id IS NOT NULL AND inventory_sha256 IS NOT NULL AND navigator_cutoff_at IS NOT NULL
        AND forgejo_cutoff_at IS NOT NULL AND verified_at IS NOT NULL AND object_count IS NOT NULL
        AND table_count IS NOT NULL AND row_count IS NOT NULL AND verification_scope IS NOT NULL)),
    CHECK ((state = 'failed') = (failure IS NOT NULL)),
    CHECK ((state IN ('verified', 'failed')) = (completed_at IS NOT NULL))
);

-- At most one open attempt per rollout and phase.
CREATE UNIQUE INDEX archive_receipt_open ON archive_receipt (rollout_id, phase)
    WHERE state IN ('pending', 'capturing', 'verified');
CREATE INDEX archive_receipt_queue ON archive_receipt (state, requested_at)
    WHERE state IN ('pending', 'capturing');

CREATE OR REPLACE FUNCTION enforce_archive_receipt_immutability() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        RAISE EXCEPTION 'Archive receipts are retained';
    END IF;
    IF OLD.state IN ('verified', 'failed') THEN
        RAISE EXCEPTION 'A completed archive receipt is immutable';
    END IF;
    IF (to_jsonb(NEW) - ARRAY['state', 'claimed_at', 'sealed_report', 'generation_id', 'inventory_sha256',
            'navigator_cutoff_at', 'forgejo_cutoff_at', 'verified_at', 'object_count', 'table_count', 'row_count',
            'verification_scope', 'failure', 'completed_at'])
        IS DISTINCT FROM
       (to_jsonb(OLD) - ARRAY['state', 'claimed_at', 'sealed_report', 'generation_id', 'inventory_sha256',
            'navigator_cutoff_at', 'forgejo_cutoff_at', 'verified_at', 'object_count', 'table_count', 'row_count',
            'verification_scope', 'failure', 'completed_at'])
    THEN
        RAISE EXCEPTION 'An archive receipt keeps the rollout it was requested for';
    END IF;
    RETURN NEW;
END;
$$;

CREATE TRIGGER archive_receipt_immutable
    BEFORE UPDATE OR DELETE ON archive_receipt
    FOR EACH ROW EXECUTE FUNCTION enforce_archive_receipt_immutability();
