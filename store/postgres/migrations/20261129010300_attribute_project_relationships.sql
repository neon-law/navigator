-- Preserve the historical Firm identifier after retirement, as relationship_log does.
ALTER TABLE relationship ADD COLUMN firm_id UUID;
ALTER TABLE entity_role ADD COLUMN firm_id UUID;
ALTER TABLE relationship ADD COLUMN project_id UUID REFERENCES project(id);
ALTER TABLE relationship ADD COLUMN actor_person_id UUID REFERENCES person(id);

-- A Project adversity observation records its author and Project on the source
-- log. Capture the owning Firm at write time, including across later moves.
CREATE FUNCTION attribute_project_relationship() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    SELECT l.actor_person_id, l.project_id, p.firm_id
    INTO NEW.actor_person_id, NEW.project_id, NEW.firm_id
    FROM relationship_log l
    JOIN project p ON p.id = l.project_id
    WHERE l.id::text = NEW.source_id #>> '{}'
      AND l.subject_type = 'project' AND l.subject_id = l.project_id
      AND l.action = 'adversity_recorded'
    FOR SHARE OF p;
    RETURN NEW;
END
$$;

CREATE TRIGGER attribute_project_relationship
BEFORE INSERT ON "relationship"
FOR EACH ROW WHEN (NEW.source_kind = 'manual' AND jsonb_typeof(NEW.source_id) = 'string')
EXECUTE FUNCTION attribute_project_relationship();
