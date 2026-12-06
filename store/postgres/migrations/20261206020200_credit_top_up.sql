-- A Credit Top-Up is a one-time Purchase that adds Workspace Credit to one
-- Project. It is paid through hosted Checkout on the Stripe account of the
-- matter state's trust route, so the top-up reaches trust in full. The client
-- also pays Stripe's processing fee at cost as a separate line, recorded here
-- beside the fee Stripe actually charged once payment is verified.
ALTER TABLE purchase ADD COLUMN project_id UUID REFERENCES project (id);
ALTER TABLE purchase ADD COLUMN processing_fee_cents BIGINT CHECK (processing_fee_cents >= 0);
ALTER TABLE purchase ADD COLUMN stripe_fee_cents BIGINT CHECK (stripe_fee_cents >= 0);
ALTER TABLE purchase ADD CONSTRAINT purchase_credit_top_up CHECK ((project_id IS NULL AND processing_fee_cents IS NULL AND stripe_fee_cents IS NULL) OR (project_id IS NOT NULL AND processing_fee_cents IS NOT NULL AND cadence = 'once' AND amount_cents >= 1000 AND stripe_account_id IS NOT NULL AND stripe_invoice_id IS NULL));
ALTER TABLE purchase DROP CONSTRAINT purchase_stripe_admission;
ALTER TABLE purchase ADD CONSTRAINT purchase_stripe_admission CHECK ((stripe_account_id IS NULL AND stripe_firm_id IS NULL AND stripe_invoice_id IS NULL) OR (stripe_account_id IS NOT NULL AND stripe_firm_id IS NOT NULL AND external_invoice_id IS NULL AND ((cadence = 'once' AND renewal_terms IS NULL AND (stripe_checkout_session_id IS NULL OR project_id IS NOT NULL)) OR (cadence <> 'once' AND renewal_terms IS NOT NULL AND btrim(renewal_terms) <> '' AND renewal_consented_at IS NOT NULL AND stripe_invoice_id IS NULL))));
ALTER TABLE purchase DROP CONSTRAINT purchase_stripe_activation;
ALTER TABLE purchase ADD CONSTRAINT purchase_stripe_activation CHECK (stripe_account_id IS NULL OR state <> 'active' OR (cadence = 'once' AND (stripe_invoice_id IS NOT NULL OR (project_id IS NOT NULL AND stripe_checkout_session_id IS NOT NULL AND stripe_fee_cents IS NOT NULL))) OR (cadence <> 'once' AND stripe_customer_id IS NOT NULL AND stripe_subscription_id IS NOT NULL AND stripe_period_end IS NOT NULL));
