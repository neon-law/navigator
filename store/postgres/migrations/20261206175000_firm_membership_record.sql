-- Firm membership is deliberate and visible (Waleed, 2026-12-05): each membership records who added it, and each
-- person's last sign-in is kept, so the firm's member list shows who is on it, who put them there, when, and whether
-- they still use it. Memberships made before this change show no one as having added them.
ALTER TABLE person_firm_role ADD COLUMN added_by UUID REFERENCES person(id) ON DELETE SET NULL;
CREATE TABLE person_sign_in (
    person_id UUID PRIMARY KEY REFERENCES person(id) ON DELETE CASCADE,
    last_signed_in_at TIMESTAMPTZ NOT NULL
);
-- Intake is granted, not implied by membership (security review S9 and S11; Waleed, 2026-12-06). A firm's admins and
-- principals reach its intake inbox; any other member only once a firm admin grants `intake_access`.
ALTER TABLE person_firm_role ADD COLUMN intake_access BOOLEAN NOT NULL DEFAULT false;
