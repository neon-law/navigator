CREATE FUNCTION check_graph_observation_scope() RETURNS trigger
LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.firm_id::text IS DISTINCT FROM current_setting('navigator.observation_firm', true)
       OR NEW.actor_person_id::text IS DISTINCT FROM current_setting('navigator.observation_actor', true)
       OR NOT EXISTS (
           SELECT 1 FROM person_firm_role
           WHERE person_id = NEW.actor_person_id AND firm_id = NEW.firm_id AND membership IN ('lawyer', 'admin')
       )
       OR (NEW.project_id IS NOT NULL AND NOT EXISTS (
           SELECT 1 FROM project WHERE id = NEW.project_id AND firm_id = NEW.firm_id FOR SHARE
       ))
       OR (NEW.subject_type = 'person' AND NOT EXISTS (
           SELECT 1 FROM firm_visible_person WHERE person_id = NEW.subject_id AND firm_id = NEW.firm_id
       ))
       OR (NEW.subject_type = 'entity' AND NOT EXISTS (
           SELECT 1 FROM firm_visible_entity WHERE entity_id = NEW.subject_id AND firm_id = NEW.firm_id
       ))
    THEN
        RAISE EXCEPTION 'invalid graph observation scope' USING ERRCODE = '42501';
    END IF;
    RETURN NEW;
END
$$;

CREATE TRIGGER check_graph_observation_scope
BEFORE INSERT ON relationship_log
FOR EACH ROW WHEN (NEW.graph_scope IS NOT NULL)
EXECUTE FUNCTION check_graph_observation_scope();
