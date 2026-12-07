-- A firm's principals: its owners or managing members, the only people who set or change rates for the firm's people
-- (Waleed, 2026-12-05). A per-firm designation on the membership, not a deployment tier and not a list of names, so
-- each firm using Navigator controls its own rates. Each firm starts with its Admin DRI as its principal; a principal
-- names the others.
ALTER TABLE person_firm_role ADD COLUMN is_principal BOOLEAN NOT NULL DEFAULT false;
DO $$
BEGIN
UPDATE person_firm_role SET is_principal = true WHERE is_dri;
END $$;
CREATE INDEX person_firm_role_principal ON person_firm_role (firm_id) WHERE is_principal;
