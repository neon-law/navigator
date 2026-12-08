-- An onboarding notation whose envelope was voided, or completed without the client's signature, is superseded: it
-- stays readable, frees the matter for a new onboarding notation, and never counts toward Official.
ALTER TABLE notation ADD COLUMN superseded_at TIMESTAMPTZ;

-- Envelopes voided before this column existed supersede their onboarding notations.
DO $$
BEGIN
UPDATE notation n SET superseded_at = s.updated_at
FROM signature s, template t
WHERE s.notation_id = n.id AND t.id = n.template_id AND t.kind = 'onboarding' AND s.state = 'voided'
  AND n.superseded_at IS NULL;
END $$;
