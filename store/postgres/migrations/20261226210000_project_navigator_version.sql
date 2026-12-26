-- The Navigator release a Project's repository pins: the top-level `version:` of the navigator.yaml on its main
-- branch, as the main-push webhook or the Nightly Project Update last read it. NULL until one of them reads a pin.
ALTER TABLE project ADD COLUMN navigator_version TEXT;
