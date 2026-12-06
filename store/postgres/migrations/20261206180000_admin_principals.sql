-- A firm's principals are its owners or managing members, and at Guieb & Shook P.C. both are firm admins (Waleed and
-- Nicholas, equal owners; Waleed, 2026-12-06), while only one admin carries the Admin DRI marker the first backfill
-- used. Every admin member becomes a principal; from here on a principal names or removes the others.
DO $$
BEGIN
UPDATE person_firm_role SET is_principal = true WHERE membership = 'admin' AND NOT is_principal;
END $$;
