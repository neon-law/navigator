ALTER TABLE brand ADD COLUMN publication_default_time TIME;
ALTER TABLE brand ADD COLUMN publication_default_zone TEXT;
ALTER TABLE brand ADD CONSTRAINT brand_publication_defaults_pair CHECK ((publication_default_time IS NULL) = (publication_default_zone IS NULL));
