ALTER TABLE firm ADD COLUMN rules_repository text
    CHECK (rules_repository IS NULL OR
           (rules_repository ~ '^[a-z0-9]+(-[a-z0-9]+)*$' AND rules_repository <> 'library'));
