ALTER TABLE credential ADD COLUMN status TEXT NOT NULL DEFAULT 'unknown' CHECK (status IN ('active', 'inactive', 'unknown'));
ALTER TABLE credential ADD COLUMN license_url TEXT;
