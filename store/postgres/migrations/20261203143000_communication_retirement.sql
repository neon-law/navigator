ALTER TABLE communication ADD COLUMN retired_at TIMESTAMPTZ;
ALTER TABLE communication ADD COLUMN retired_by UUID REFERENCES person(id);
ALTER TABLE communication ADD COLUMN retirement_reason TEXT;
ALTER TABLE communication ADD CONSTRAINT communication_retirement_complete CHECK ((retired_at IS NULL AND retired_by IS NULL AND retirement_reason IS NULL) OR (retired_at IS NOT NULL AND retired_by IS NOT NULL AND retirement_reason IS NOT NULL));
