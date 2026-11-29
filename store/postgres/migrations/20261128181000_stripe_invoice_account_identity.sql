-- One Stripe invoice can be attributed to only one matter on its account.
CREATE UNIQUE INDEX matter_invoice_stripe_identity
    ON matter_invoice (stripe_account_id, external_id)
    WHERE source = 'stripe' AND stripe_account_id IS NOT NULL AND external_id IS NOT NULL;
