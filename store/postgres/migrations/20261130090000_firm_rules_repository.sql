ALTER TABLE firm ADD COLUMN rules_repository TEXT CHECK (rules_repository ~ '^[a-z0-9]+(-[a-z0-9]+)*$' AND rules_repository <> 'library');
