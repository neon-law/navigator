WITH firm_project AS (
    SELECT id, entity_id FROM project WHERE firm_id = $1
),
evidence(source, record_id, person_id, entity_id, project_id, relationship) AS (
    SELECT 'person', person_id, person_id, NULL::uuid, NULL::uuid, 'identity'
    FROM firm_visible_person WHERE firm_id = $1 AND person_id IS DISTINCT FROM $2
    UNION ALL
    SELECT 'entity', entity_id, NULL, entity_id, NULL, 'identity'
    FROM firm_visible_entity WHERE firm_id = $1
    UNION ALL
    SELECT 'project', id, NULL, entity_id, id, 'project entity' FROM firm_project
    UNION ALL
    SELECT 'participation', r.id, r.person_id, NULL, r.project_id, r.participation
    FROM person_project_role r JOIN firm_project p ON p.id = r.project_id
    UNION ALL
    SELECT 'project_reference', r.id, r.person_id, r.entity_id, r.project_id, r.reason
    FROM project_reference r JOIN firm_project p ON p.id = r.project_id
    UNION ALL
    SELECT 'relationship_log', l.id,
           CASE WHEN l.subject_type = 'person' THEN l.subject_id END,
           CASE WHEN l.subject_type = 'entity' THEN l.subject_id END,
           l.project_id, l.action
    FROM relationship_log l LEFT JOIN firm_project p ON p.id = l.project_id
    WHERE (l.firm_id = $1 AND (l.project_id IS NULL OR p.id IS NOT NULL))
       OR (l.firm_id IS NULL AND p.id IS NOT NULL)
)
SELECT evidence.source, evidence.record_id,
       coalesce(p.id, e.id) AS subject_id, coalesce(p.name, e.name) AS name,
       evidence.project_id, evidence.relationship,
       ARRAY[coalesce(p.family_name, ''), concat_ws(' ', p.given_name, p.family_name)] AS other_names,
       ARRAY(SELECT p.email::text WHERE p.email IS NOT NULL
             UNION SELECT m.id FROM person_mailbox m WHERE m.person_id = p.id) AS emails
FROM evidence
LEFT JOIN person p ON p.id = evidence.person_id
LEFT JOIN entity e ON e.id = evidence.entity_id
WHERE p.id IS NOT NULL OR e.id IS NOT NULL
