-- One eFileNV envelope carries several lead filings, each accepted, returned and served on its own. A lead row names
-- the envelope it rode in; the envelope's own row keeps the one receipt and fee. `filed_at` keeps the court-local
-- filing time exactly as the provider printed it.
ALTER TABLE efiling_transactions ADD COLUMN envelope TEXT CHECK (envelope IS NULL OR envelope <> '');
ALTER TABLE efiling_transactions ADD COLUMN service_status TEXT NOT NULL DEFAULT 'pending' CHECK (service_status IN ('pending', 'served'));
ALTER TABLE efiling_transactions ADD COLUMN filed_at TEXT;
CREATE INDEX efiling_transactions_envelope ON efiling_transactions (project_id, envelope) WHERE envelope IS NOT NULL;
