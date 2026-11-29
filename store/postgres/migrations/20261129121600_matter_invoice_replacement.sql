-- A reviewed replacement charges the original balance and retains the original receipts.
CREATE TABLE matter_invoice_replacement (
    original_invoice_id UUID PRIMARY KEY REFERENCES matter_invoice(id),
    replacement_invoice_id UUID NOT NULL UNIQUE REFERENCES matter_invoice(id),
    carried_cents BIGINT NOT NULL CHECK (carried_cents >= 0),
    approved_by UUID REFERENCES person(id),
    approved_at TIMESTAMPTZ,
    CHECK (original_invoice_id <> replacement_invoice_id),
    CHECK ((approved_by IS NULL) = (approved_at IS NULL))
);

CREATE FUNCTION reserve_matter_invoice_replacement() RETURNS TRIGGER LANGUAGE plpgsql AS $$
DECLARE
    original matter_invoice%ROWTYPE;
    paid NUMERIC;
BEGIN
    IF NEW.composition->>'replaces_invoice_id' IS NULL THEN
        RETURN NEW;
    END IF;

    SELECT * INTO original FROM matter_invoice
    WHERE id = (NEW.composition->>'replaces_invoice_id')::uuid
      AND project_id = NEW.project_id AND currency = NEW.currency
      AND status IN ('sent', 'paid', 'void', 'uncollectible')
    FOR UPDATE;
    IF NOT FOUND OR NEW.source <> 'stripe' OR NEW.status <> 'pending' THEN
        RAISE check_violation USING CONSTRAINT = 'matter_invoice_replacement_terms',
            MESSAGE = 'Select an issued invoice on the same matter in the same currency';
    END IF;

    SELECT coalesce(sum(p.amount_cents), 0) INTO paid
    FROM matter_invoice_payment p WHERE p.invoice_id = original.id;
    IF (original.status = 'paid' AND paid < original.amount_cents) OR
       NEW.amount_cents <> greatest(original.amount_cents - paid, 0) OR
       (NEW.composition->>'carried_cents')::bigint IS DISTINCT FROM least(paid, original.amount_cents) THEN
        RAISE check_violation USING CONSTRAINT = 'matter_invoice_replacement_terms',
            MESSAGE = 'Replacement must carry all money already applied and preserve the outstanding balance';
    END IF;

    INSERT INTO matter_invoice_replacement (original_invoice_id, replacement_invoice_id, carried_cents)
    VALUES (original.id, NEW.id, least(paid, original.amount_cents));
    RETURN NEW;
END
$$;

CREATE TRIGGER matter_invoice_replacement_reservation
    AFTER INSERT ON matter_invoice
    FOR EACH ROW EXECUTE FUNCTION reserve_matter_invoice_replacement();

CREATE FUNCTION protect_replaced_invoice_payment() RETURNS TRIGGER LANGUAGE plpgsql AS $$
BEGIN
    -- Serialize payment admission and replacement approval on the original invoice.
    PERFORM FROM matter_invoice WHERE id = NEW.invoice_id FOR UPDATE;
    IF EXISTS (SELECT FROM matter_invoice_replacement
               WHERE original_invoice_id = NEW.invoice_id AND approved_at IS NOT NULL)
       AND NOT EXISTS (
           SELECT FROM matter_invoice_payment
           WHERE invoice_id = NEW.invoice_id AND source = NEW.source
             AND external_id = NEW.external_id AND amount_cents = NEW.amount_cents
       ) THEN
        RAISE check_violation USING CONSTRAINT = 'matter_invoice_replacement_terms',
            MESSAGE = 'Record further payment on the replacement invoice';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER matter_invoice_replacement_payment
    BEFORE INSERT ON matter_invoice_payment
    FOR EACH ROW EXECUTE FUNCTION protect_replaced_invoice_payment();

CREATE FUNCTION approve_matter_invoice_replacement(
    project UUID, replacement UUID, actor UUID, inactive_confirmed BOOLEAN
) RETURNS BOOLEAN LANGUAGE plpgsql AS $$
DECLARE
    change matter_invoice_replacement%ROWTYPE;
    original matter_invoice%ROWTYPE;
    draft matter_invoice%ROWTYPE;
    paid NUMERIC;
BEGIN
    SELECT r.* INTO change FROM matter_invoice_replacement r
    JOIN matter_invoice i ON i.id = r.replacement_invoice_id
    WHERE i.id = replacement AND i.project_id = project
    FOR UPDATE OF r;
    IF NOT FOUND THEN
        RETURN false;
    END IF;
    IF change.approved_at IS NOT NULL THEN
        RETURN true;
    END IF;

    SELECT * INTO original FROM matter_invoice WHERE id = change.original_invoice_id FOR UPDATE;
    SELECT * INTO draft FROM matter_invoice WHERE id = replacement FOR UPDATE;
    SELECT coalesce(sum(p.amount_cents), 0) INTO paid
    FROM matter_invoice_payment p WHERE p.invoice_id = original.id;
    IF inactive_confirmed IS DISTINCT FROM true OR draft.status <> 'draft' OR
       original.project_id <> project OR
       (original.source = 'stripe' AND original.status NOT IN ('void', 'paid')) OR
       (original.status = 'paid' AND paid < original.amount_cents) OR
       change.carried_cents <> least(paid, original.amount_cents) OR
       draft.amount_cents <> greatest(original.amount_cents - paid, 0) THEN
        RAISE check_violation USING CONSTRAINT = 'matter_invoice_replacement_terms',
            MESSAGE = 'Confirm the original no longer collects payment and review its current balance';
    END IF;

    PERFORM set_config('navigator.time_entry_actor', actor::text, true),
            set_config('navigator.time_entry_event_kind', 'invoiced', true),
            set_config('navigator.project_cost_actor', actor::text, true),
            set_config('navigator.project_cost_event_kind', 'invoice_linked', true),
            set_config('navigator.project_cost_event_detail', 'Invoice replacement', true);
    UPDATE time_entry SET matter_invoice_id = replacement, updated_at = now()
    WHERE project_id = project AND matter_invoice_id = original.id;
    UPDATE project_costs SET matter_invoice_id = replacement, updated_at = now()
    WHERE project_id = project AND matter_invoice_id = original.id;
    UPDATE matter_invoice SET status = 'void', status_reason = 'Replaced with reviewed Stripe invoice',
           client_visible = false, updated_at = now()
    WHERE id = original.id;
    UPDATE matter_invoice_replacement SET approved_by = actor, approved_at = now()
    WHERE original_invoice_id = original.id;

    RETURN true;
END
$$;

CREATE FUNCTION require_matter_invoice_replacement_approval() RETURNS TRIGGER LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.status IN ('sent', 'paid') AND EXISTS (
        SELECT FROM matter_invoice_replacement
        WHERE replacement_invoice_id = NEW.id AND approved_at IS NULL
    ) THEN
        RAISE check_violation USING CONSTRAINT = 'matter_invoice_replacement_terms',
            MESSAGE = 'Approve the replacement before collecting payment';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER matter_invoice_replacement_approval
    BEFORE UPDATE OF status ON matter_invoice
    FOR EACH ROW EXECUTE FUNCTION require_matter_invoice_replacement_approval();

-- An approved replacement inherits the fund allocation on every earlier invoice.
CREATE FUNCTION matter_invoice_credit_send_error(invoice UUID, project UUID)
RETURNS TEXT LANGUAGE sql STABLE AS $$
    WITH RECURSIVE lineage AS (
        SELECT m.id, m.project_id, m.currency, m.composition
        FROM matter_invoice m WHERE m.id = invoice AND m.project_id = project
        UNION ALL
        SELECT original.id, original.project_id, original.currency, original.composition
        FROM lineage next
        JOIN matter_invoice_replacement r
          ON r.replacement_invoice_id = next.id AND r.approved_at IS NOT NULL
        JOIN matter_invoice original ON original.id = r.original_invoice_id
    )
    SELECT CASE
        WHEN EXISTS (
            SELECT FROM lineage current_invoice
            WHERE current_invoice.id = invoice
              AND NOT EXISTS (SELECT FROM matter_invoice_credit c WHERE c.invoice_id = invoice)
              AND EXISTS (
                  SELECT FROM jsonb_array_elements(current_invoice.composition->'line_items') line
                  WHERE line->>'description' LIKE 'Credit for prior payment — %'
                    AND (line->>'unit_amount_cents')::bigint < 0
              )
        ) THEN 'unsupported_legacy_credit'
        WHEN EXISTS (
            SELECT FROM lineage i
            JOIN matter_invoice_credit c ON c.invoice_id = i.id
            LEFT JOIN LATERAL matter_invoice_credit_transfer(c.transfer_entry_id, i.project_id, i.currency)
                evidence ON evidence.transfer_key = c.transfer_key
            CROSS JOIN LATERAL (
                SELECT coalesce(sum(used.amount_cents), 0) AS total,
                       coalesce(sum(used.amount_cents) FILTER (WHERE other.project_id = i.project_id), 0) AS on_matter
                FROM matter_invoice_credit used
                JOIN matter_invoice other ON other.id = used.invoice_id
                WHERE used.transfer_key = c.transfer_key
            ) reserved
            WHERE c.transfer_entry_id IS NOT NULL AND (evidence.available_cents IS NULL
                OR reserved.on_matter > evidence.available_cents OR reserved.total > evidence.transfer_total_cents)
        ) THEN 'uncleared_trust_transfer'
    END;
$$;
