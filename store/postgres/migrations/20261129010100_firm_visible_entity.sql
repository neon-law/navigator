CREATE VIEW firm_visible_entity AS
SELECT id AS firm_id, entity_id FROM firm
UNION
SELECT firm_id, entity_id FROM project WHERE firm_id IS NOT NULL
UNION
SELECT p.firm_id, r.entity_id FROM project_reference r
JOIN project p ON p.id = r.project_id
WHERE p.firm_id IS NOT NULL AND r.entity_id IS NOT NULL;
