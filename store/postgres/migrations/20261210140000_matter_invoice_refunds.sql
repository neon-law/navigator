-- Refunds and disputes on the Matter Invoice ledger (ENG-1441).
--
-- A refund is evidence like a payment: its own row, negative, retained
-- forever. The amount check widens from strictly positive to non-zero, and
-- Stripe's processing fee (read off the refund's balance transaction, as
-- the IOLTA top-up lane does) is recorded beside it. A charge under a
-- Stripe dispute holds the invoice's status.
ALTER TABLE matter_invoice_payment
    DROP CONSTRAINT matter_invoice_payment_amount_cents_check;
ALTER TABLE matter_invoice_payment
    ADD CONSTRAINT matter_invoice_payment_amount_check CHECK (amount_cents <> 0);
ALTER TABLE matter_invoice_payment
    ADD COLUMN fee_cents BIGINT NOT NULL DEFAULT 0 CHECK (fee_cents >= 0);

ALTER TABLE matter_invoice DROP CONSTRAINT matter_invoice_status_check;
ALTER TABLE matter_invoice
    ADD CONSTRAINT matter_invoice_status_check
    CHECK (status IN ('pending', 'draft', 'sent', 'paid', 'void', 'uncollectible', 'disputed'));
