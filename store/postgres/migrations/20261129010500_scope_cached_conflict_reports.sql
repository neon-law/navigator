-- A cached result belongs to the Firm that screened the matter.
ALTER TABLE plan_intake ADD COLUMN conflict_firm_id UUID;
