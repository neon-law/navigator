-- The Brand whose letterhead framed a Notation's rendered document, that letterhead's revision, and when the render was
-- assembled. A render whose Brand differs from the Project's Brand is stale and cannot be prepared for signature.
ALTER TABLE notation ADD COLUMN rendered_brand_key TEXT;
ALTER TABLE notation ADD COLUMN rendered_letterhead_revision TEXT;
ALTER TABLE notation ADD COLUMN rendered_at TIMESTAMPTZ;
