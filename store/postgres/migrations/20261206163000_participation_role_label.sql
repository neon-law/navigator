-- The firm names each person's role on a matter (Waleed, 2026-12-05): Paralegal, Legal assistant, Co-counsel, or any
-- other words it types. The label is display only; access still follows the person's tier and participation.
ALTER TABLE person_project_role ADD COLUMN role_label TEXT;
ALTER TABLE person_project_role ADD CONSTRAINT person_project_role_label_check CHECK (role_label IS NULL OR char_length(btrim(role_label)) BETWEEN 1 AND 60);
