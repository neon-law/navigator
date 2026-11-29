-- An intake hold is the only result available for unreviewed historical evidence.
WITH RECURSIVE
edges(a, b, confidence, unreviewed) AS (
    SELECT 'person:' || person_id, 'entity:' || entity_id, 100, firm_id IS NULL FROM entity_role
     WHERE firm_id = $1 OR firm_id IS NULL
    UNION ALL
    SELECT (r."in"->>'tb') || ':' || (r."in"#>>'{id,Uuid}'),
           (r."out"->>'tb') || ':' || (r."out"#>>'{id,Uuid}'),
           r.confidence_pct::integer, r.firm_id IS NULL
      FROM relationship r
     WHERE r.firm_id IS NULL OR (r.firm_id = $1 AND (r.project_id IS NULL OR EXISTS (
         SELECT 1 FROM project p WHERE p.id = r.project_id AND p.firm_id = $1)))
),
walk(node, visited, confidence, unreviewed, hops) AS (
    SELECT anchor, ARRAY[anchor], 100, false, 0
      FROM unnest(ARRAY['person:' || $2::uuid, 'entity:' || $3::uuid]) AS anchor
    UNION ALL
    SELECT step.node, w.visited || step.node, w.confidence * e.confidence / 100,
           w.unreviewed OR e.unreviewed, w.hops + 1
      FROM walk w JOIN edges e ON w.node IN (e.a, e.b)
      CROSS JOIN LATERAL (SELECT CASE WHEN w.node = e.a THEN e.b ELSE e.a END AS node) step
     WHERE w.hops < $4 AND NOT step.node = ANY(w.visited)
       AND w.confidence * e.confidence / 100 >= $5
),
evidence(node, unreviewed) AS (
    SELECT endpoint, p.firm_id IS NULL
      FROM project p JOIN person_project_role pr ON pr.project_id = p.id
      CROSS JOIN LATERAL unnest(ARRAY['person:' || pr.person_id, 'entity:' || p.entity_id]) endpoint
     WHERE pr.is_client_dri AND pr.person_id <> $2 AND p.status <> 'archived'
       AND (p.firm_id IS NULL OR p.firm_id = $1)
    UNION ALL
    SELECT 'entity:' || d.entity_id, p.firm_id IS NULL
      FROM disclosure d LEFT JOIN project p ON p.id = d.project_id
     WHERE d.kind = ANY($6) AND (p.firm_id IS NULL OR p.firm_id = $1)
)
SELECT EXISTS (SELECT 1 FROM walk JOIN evidence USING (node)
               WHERE walk.unreviewed OR evidence.unreviewed)
