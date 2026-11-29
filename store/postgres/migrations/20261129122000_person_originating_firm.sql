-- A contact can be created before its first Project. Record the creating Firm
-- without granting the contact membership or retroactively attributing older rows.
ALTER TABLE person ADD COLUMN originating_firm_id UUID REFERENCES firm(id) ON DELETE SET NULL;
CREATE INDEX person_originating_firm ON person(originating_firm_id) WHERE originating_firm_id IS NOT NULL;

CREATE OR REPLACE VIEW firm_visible_person AS
SELECT firm_id, person_id FROM person_firm_role
UNION
SELECT p.firm_id, r.person_id FROM person_project_role r
JOIN project p ON p.id = r.project_id WHERE p.firm_id IS NOT NULL
UNION
SELECT originating_firm_id, id FROM person WHERE originating_firm_id IS NOT NULL;
