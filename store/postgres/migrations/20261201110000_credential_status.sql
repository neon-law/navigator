ALTER TABLE credential
    ADD COLUMN status TEXT NOT NULL DEFAULT 'unknown' CHECK (status IN ('active', 'inactive', 'unknown')),
    ADD COLUMN license_url TEXT;
