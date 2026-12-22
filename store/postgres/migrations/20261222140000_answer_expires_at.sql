-- Optional freshness bound on an Answer. A Project Answer past this instant is asked again.
ALTER TABLE answer ADD COLUMN expires_at TIMESTAMPTZ;
