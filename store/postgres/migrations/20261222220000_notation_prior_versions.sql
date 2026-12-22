-- The newest notation that replaces this one, or NULL. Two notations are versions of one document when they share a
-- matter and either the template code and respondent, or the onboarding kind: a matter has one onboarding letter.
-- A retired draft and a counsel preview never replace anything.
CREATE FUNCTION notation_replacement(prior_id UUID) RETURNS UUID
    LANGUAGE sql STABLE
    AS $$
    SELECT newer.id
    FROM notation prior
    JOIN template prior_template ON prior_template.id = prior.template_id
    JOIN notation newer ON newer.project_id = prior.project_id
        AND (newer.inserted_at, newer.id) > (prior.inserted_at, prior.id)
    JOIN template newer_template ON newer_template.id = newer.template_id
    WHERE prior.id = prior_id
      AND newer.state <> 'retired'
      AND NOT starts_with(COALESCE(prior.template_source_commit_sha, ''), 'counsel-preview:')
      AND NOT starts_with(COALESCE(newer.template_source_commit_sha, ''), 'counsel-preview:')
      AND ((newer_template.code = prior_template.code AND newer.person_id = prior.person_id)
           OR (newer_template.kind = 'onboarding' AND prior_template.kind = 'onboarding'))
    ORDER BY newer.inserted_at DESC, newer.id DESC
    LIMIT 1
$$;

-- An ended notation with a replacement is history: lists show the replacement instead.
CREATE FUNCTION notation_is_prior_version(candidate UUID) RETURNS BOOLEAN
    LANGUAGE sql STABLE
    AS $$
    SELECT EXISTS (SELECT 1 FROM notation
                   WHERE id = candidate AND (superseded_at IS NOT NULL OR state = 'retired'))
           AND notation_replacement(candidate) IS NOT NULL
$$;

-- Versions replaced before this rule existed end now. One that finished, was signed, or is out for signature stays.
DO $$
BEGIN
UPDATE notation prior SET superseded_at = now()
WHERE prior.superseded_at IS NULL AND prior.state NOT IN ('END', 'retired')
  AND NOT EXISTS (SELECT 1 FROM signature s
                  WHERE s.notation_id = prior.id AND s.state IN ('requested', 'completed'))
  AND notation_replacement(prior.id) IS NOT NULL;
END $$;
