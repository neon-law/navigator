-- Per party, whether the provider's portal electronically served the filing, read from the portal: a JSON array of
-- {"party": "<name as the portal shows it>", "served": true|false}. `service_status` stays the row-level answer.
ALTER TABLE efiling_transactions ADD COLUMN party_service JSONB NOT NULL DEFAULT '[]'::jsonb CHECK (jsonb_typeof(party_service) = 'array');
