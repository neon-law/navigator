-- Preserve account and invoice relationships as external references.
ALTER TABLE entity RENAME COLUMN xero_id TO accounting_contact_id;
ALTER TABLE person RENAME COLUMN xero_contact_id TO accounting_contact_id;
ALTER TABLE iolta_account RENAME COLUMN xero_account_code TO external_account_code;
ALTER TABLE iolta_account RENAME COLUMN xero_account_id TO external_account_id;
ALTER TABLE iolta_withdrawal RENAME COLUMN xero_transaction_id TO external_transaction_id;
ALTER TABLE product RENAME COLUMN xero_item_code TO external_item_code;
ALTER TABLE purchase RENAME COLUMN legacy_xero_invoice_id TO external_invoice_id;
ALTER TABLE purchase RENAME COLUMN legacy_xero_repeating_invoice_id TO external_recurring_invoice_id;
DO $$
BEGIN
    ALTER VIEW person_directory RENAME COLUMN xero_contact_id TO accounting_contact_id;
END
$$;

ALTER TABLE matter_invoice DROP CONSTRAINT matter_invoice_source_check;
ALTER TABLE matter_invoice_payment DROP CONSTRAINT matter_invoice_payment_source_check;

DO $$
BEGIN
    UPDATE matter_invoice SET source = 'imported' WHERE source = 'xero';
    -- Existing payment receipts remain immutable. Enforce current sources on new rows.
    ALTER TABLE matter_invoice_payment ADD CONSTRAINT matter_invoice_payment_source_check
        CHECK (source IN ('stripe', 'in_person', 'check', 'wire', 'other', 'imported')) NOT VALID;
    UPDATE firm_integration_secret SET status = 'revoked', updated_at = now()
        WHERE provider = 'xero' AND status = 'active';
END
$$;

ALTER TABLE matter_invoice ADD CONSTRAINT matter_invoice_source_check CHECK (source IN ('stripe', 'in_person', 'check', 'wire', 'other', 'imported'));
