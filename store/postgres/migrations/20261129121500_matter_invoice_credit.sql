-- Reserve credit before submitting an invoice draft to Stripe.
-- Keep the allocation with its invoice, including after the invoice is replaced.
CREATE TABLE matter_invoice_credit (
    invoice_id UUID PRIMARY KEY REFERENCES matter_invoice(id),
    payment_id UUID REFERENCES matter_invoice_payment(id),
    transfer_entry_id UUID REFERENCES journal_entry(id),
    transfer_key TEXT,
    amount_cents BIGINT NOT NULL CHECK (amount_cents > 0),
    CHECK (num_nonnulls(payment_id, transfer_entry_id) = 1),
    CHECK ((transfer_entry_id IS NULL) = (transfer_key IS NULL))
);
CREATE INDEX matter_invoice_credit_payment ON matter_invoice_credit (payment_id);

CREATE INDEX matter_invoice_credit_transfer ON matter_invoice_credit (transfer_key);

-- A trust credit uses the cleared bank transfer and its exact Project allocation.
CREATE FUNCTION matter_invoice_credit_transfer(transfer UUID, project UUID, currency TEXT)
RETURNS TABLE (transfer_key TEXT, available_cents NUMERIC, transfer_total_cents NUMERIC) LANGUAGE sql AS $$
    WITH eligible AS (
        SELECT e.id, e.firm_id
        FROM journal_entry e
        JOIN project p ON p.firm_id = e.firm_id
        WHERE e.id = transfer AND p.id = project
          AND e.reversal_of IS NULL
          AND NOT EXISTS (SELECT FROM journal_entry r WHERE r.reversal_of = e.id)
          AND NOT EXISTS (
              SELECT FROM jsonb_array_elements(e.payload->'links') link
              WHERE link->>'kind' = 'invoice_payment'
          )
    ), allocation AS (
        SELECT least(
            coalesce(sum(-p.quantity) FILTER (
                WHERE p.category = 'trust' AND p.ownership = 'client' AND p.quantity < 0), 0),
            coalesce(sum(p.quantity) FILTER (
                WHERE p.category IN ('earned_fee', 'reimbursement')
                  AND p.ownership = 'firm' AND p.quantity > 0), 0)
        ) AS cents
        FROM eligible e JOIN journal_posting p ON p.entry_id = e.id
        WHERE p.project_id = project
          AND p.unit = jsonb_build_object('kind', 'fiat', 'currency', currency, 'decimals', 2)
    ), snapshots AS (
        SELECT jsonb_build_array(e.firm_id, ref.provider, ref.provider_scope,
                                 snapshot.payload->'facts'->>'transfer_id')::text AS key,
               snapshot.payload
        FROM eligible e
        JOIN journal_entry_source source ON source.entry_id = e.id
        JOIN journal_source_reference ref ON ref.id = source.source_id AND ref.firm_id = e.firm_id
        JOIN LATERAL (
            SELECT s.payload FROM journal_source_snapshot s
            WHERE s.source_id = ref.id AND s.firm_id = e.firm_id
            ORDER BY s.retrieved_at DESC, s.id DESC LIMIT 1
        ) snapshot ON true
        WHERE snapshot.payload->'facts'->>'kind' = 'bank_transfer'
          AND snapshot.payload->'facts'->>'transfer_id' IS NOT NULL
          AND snapshot.payload->'unit' = jsonb_build_object('kind', 'fiat', 'currency', currency, 'decimals', 2)
    )
    SELECT min(s.key), a.cents, min(abs((s.payload->>'quantity')::numeric))
    FROM snapshots s CROSS JOIN allocation a
    GROUP BY a.cents
    HAVING count(DISTINCT s.key) = 1
       AND bool_and(coalesce(s.payload->>'status' = 'completed'
                    AND s.payload->'facts'->'reconciled' = 'true'::jsonb, false))
       AND a.cents > 0;
$$;

CREATE FUNCTION reserve_matter_invoice_credit() RETURNS TRIGGER LANGUAGE plpgsql AS $$
DECLARE
    credit JSONB := NEW.composition->'credit';
    receipt RECORD;
    used_from_receipt NUMERIC;
    available_for_matter NUMERIC;
    cents BIGINT;
    transfer UUID;
    transfer_identity TEXT;
    authorized_cents NUMERIC;
    transfer_total_cents NUMERIC;
BEGIN
    IF credit IS NULL OR credit = 'null'::jsonb THEN
        RETURN NEW;
    END IF;
    cents := (credit->>'amount_cents')::bigint;
    transfer := (credit->>'transfer_entry_id')::uuid;
    IF cents IS NULL OR cents <= 0 OR
       num_nonnulls(credit->>'payment_id', transfer) <> 1 THEN
        RAISE check_violation USING CONSTRAINT = 'matter_invoice_credit_available',
            MESSAGE = 'Select one payment or cleared trust transfer';
    END IF;

    IF transfer IS NOT NULL THEN
        SELECT evidence.transfer_key, evidence.available_cents, evidence.transfer_total_cents
        INTO transfer_identity, authorized_cents, transfer_total_cents
        FROM matter_invoice_credit_transfer(transfer, NEW.project_id, NEW.currency) evidence;
        IF NOT FOUND THEN
            RAISE check_violation USING CONSTRAINT = 'matter_invoice_credit_available',
                MESSAGE = 'Select a cleared and unallocated trust transfer on this matter';
        END IF;

        -- Multiple journal references to one bank transfer share a reservation.
        PERFORM pg_advisory_xact_lock(hashtextextended(transfer_identity, 0));
        SELECT coalesce(sum(c.amount_cents), 0),
               coalesce(sum(c.amount_cents) FILTER (WHERE i.project_id = NEW.project_id), 0)
        INTO used_from_receipt, available_for_matter
        FROM matter_invoice_credit c
        JOIN matter_invoice i ON i.id = c.invoice_id
        WHERE c.transfer_key = transfer_identity;
        IF cents > least(authorized_cents - available_for_matter,
                         transfer_total_cents - used_from_receipt) THEN
            RAISE check_violation USING CONSTRAINT = 'matter_invoice_credit_available',
                MESSAGE = 'The credit exceeds the available trust transfer balance';
        END IF;

        INSERT INTO matter_invoice_credit (invoice_id, transfer_entry_id, transfer_key, amount_cents)
        VALUES (NEW.id, transfer, transfer_identity, cents);
        RETURN NEW;
    END IF;

    -- Serialize allocations from payments on the same original invoice.
    SELECT p.id, p.amount_cents AS paid, i.id AS original, i.amount_cents AS billed
    INTO receipt
    FROM matter_invoice_payment p
    JOIN matter_invoice i ON i.id = p.invoice_id
    WHERE p.id = (credit->>'payment_id')::uuid
      AND i.project_id = NEW.project_id AND i.currency = NEW.currency
      AND i.status IN ('sent', 'paid', 'uncollectible')
    FOR UPDATE OF i;
    IF NOT FOUND THEN
        RAISE check_violation USING CONSTRAINT = 'matter_invoice_credit_available',
            MESSAGE = 'Select a payment on this matter in the invoice currency';
    END IF;

    SELECT coalesce(sum(c.amount_cents), 0),
           coalesce(sum(c.amount_cents) FILTER (WHERE c.payment_id = receipt.id), 0)
    INTO available_for_matter, used_from_receipt
    FROM matter_invoice_credit c
    JOIN matter_invoice_payment p ON p.id = c.payment_id
    WHERE p.invoice_id = receipt.original;

    SELECT coalesce(sum(p.amount_cents), 0) - receipt.billed - available_for_matter
    INTO available_for_matter
    FROM matter_invoice_payment p
    WHERE p.invoice_id = receipt.original;

    IF cents > least(available_for_matter, receipt.paid - used_from_receipt) THEN
        RAISE check_violation USING CONSTRAINT = 'matter_invoice_credit_available',
            MESSAGE = 'The credit exceeds the unapplied amount on this payment';
    END IF;

    INSERT INTO matter_invoice_credit (invoice_id, payment_id, amount_cents)
    VALUES (NEW.id, receipt.id, cents);
    RETURN NEW;
END
$$;

CREATE TRIGGER matter_invoice_credit_reservation
    AFTER INSERT ON matter_invoice
    FOR EACH ROW EXECUTE FUNCTION reserve_matter_invoice_credit();
