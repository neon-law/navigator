-- Build the parameter set from persisted ownership before each AGE traversal.
-- Ambiguous and unattributed sources contribute neither vertices nor counts.
CREATE FUNCTION graph_firm_frontier(input jsonb, firms uuid[]) RETURNS ag_catalog.agtype
LANGUAGE SQL STABLE SET search_path = pg_catalog, public, ag_catalog AS $$
    SELECT (input || jsonb_build_object(
        'firms', to_jsonb(firms),
        'roles', COALESCE((SELECT jsonb_agg(person_id::text || '/' || entity_id::text || '/' || role)
                             FROM entity_role WHERE firm_id = ANY(firms)), '[]'),
        'projects', COALESCE((SELECT jsonb_agg(id::text) FROM project WHERE firm_id = ANY(firms)), '[]'),
        'sources', COALESCE((
            SELECT jsonb_agg(source) FROM (
                SELECT COALESCE(r.source_id->'id'->>'Uuid', r.source_id #>> '{}') AS source
                FROM relationship r LEFT JOIN project p ON p.id = r.project_id
                WHERE r.source_id IS NOT NULL
                GROUP BY 1 HAVING bool_and(COALESCE(r.firm_id = ANY(firms), false)
                    AND (r.project_id IS NULL OR p.firm_id IS NOT DISTINCT FROM r.firm_id)
                    AND (input->>'project' IS NULL OR r.project_id::text IS NOT DISTINCT FROM input->>'project'))
            ) attributed WHERE source IS NOT NULL
        ), '[]')
    ))::text::ag_catalog.agtype;
$$;

CREATE OR REPLACE FUNCTION graph_project_attach(seed text)
RETURNS SETOF ag_catalog.agtype
LANGUAGE plpgsql
SET search_path = public, ag_catalog
AS $$
DECLARE
    payload agtype := graph_firm_frontier(seed::jsonb, ARRAY(SELECT firm_id FROM project WHERE id = (seed::jsonb->>'seed')::uuid AND firm_id IS NOT NULL));
BEGIN
    RETURN QUERY
    SELECT * FROM cypher('navigator_graph', $Q$
        MATCH (n)-[r:WORKS_ON]-(p:Project)
        WHERE p.id = $seed AND p.id IN $projects
        RETURN DISTINCT {edge_id: id(r), edge_type: 'WORKS_ON', kind: null, role: r.role,
                         confidence_pct: null, from_id: startNode(r).id,
                         from_label: label(startNode(r)), to_id: endNode(r).id,
                         to_label: label(endNode(r)),
                         from_name: startNode(r).name,
                         to_name: endNode(r).name}
    $Q$, payload) AS (edge agtype);
    RETURN QUERY
    SELECT * FROM cypher('navigator_graph', $Q$
        MATCH (n)-[r:HANDLES]->(p:Project)
        WHERE p.id = $seed AND p.id IN $projects
        RETURN DISTINCT {edge_id: id(r), edge_type: 'HANDLES', kind: null, role: null,
                         confidence_pct: null, from_id: startNode(r).id,
                         from_label: label(startNode(r)), to_id: endNode(r).id,
                         to_label: label(endNode(r)),
                         from_name: startNode(r).name,
                         to_name: endNode(r).name}
    $Q$, payload) AS (edge agtype);
END
$$;

CREATE OR REPLACE FUNCTION graph_project_expand(frontier text)
RETURNS SETOF ag_catalog.agtype
LANGUAGE plpgsql
SET search_path = public, ag_catalog
AS $$
DECLARE
    payload agtype := graph_firm_frontier(frontier::jsonb, ARRAY(SELECT firm_id FROM project WHERE id = (frontier::jsonb->>'project')::uuid AND firm_id IS NOT NULL));
BEGIN
    RETURN QUERY
    SELECT * FROM cypher('navigator_graph', $Q$
        MATCH (a)-[r:RELATIONSHIP]-(x)
        WHERE a.id IN $frontier AND r.source_id IN $sources
        RETURN DISTINCT {edge_id: id(r), edge_type: 'RELATIONSHIP', kind: r.kind, role: null,
                         confidence_pct: r.confidence_pct, source_kind: r.source_kind,
                         from_id: startNode(r).id, from_label: label(startNode(r)),
                         to_id: endNode(r).id, to_label: label(endNode(r)),
                         from_name: startNode(r).name,
                         to_name: endNode(r).name}
    $Q$, payload) AS (edge agtype);

    RETURN QUERY
    SELECT * FROM cypher('navigator_graph', $Q$
        MATCH (a)-[r:MEMBER_OF]->(x)
        WHERE a.id IN $frontier AND x.id IN $firms
        RETURN DISTINCT {edge_id: id(r), edge_type: 'MEMBER_OF', kind: null, role: null,
                         confidence_pct: null, source_kind: null,
                         from_id: startNode(r).id, from_label: label(startNode(r)),
                         to_id: endNode(r).id, to_label: label(endNode(r)),
                         from_name: startNode(r).name,
                         to_name: endNode(r).name}
    $Q$, payload) AS (edge agtype);
END
$$;

CREATE OR REPLACE FUNCTION graph_lawyer_expand(frontier text)
RETURNS SETOF ag_catalog.agtype
LANGUAGE plpgsql
SET search_path = public, ag_catalog
AS $$
DECLARE
    payload agtype := graph_firm_frontier(frontier::jsonb, ARRAY(SELECT (value)::uuid FROM jsonb_array_elements_text(frontier::jsonb->'firms')));
BEGIN
    RETURN QUERY
    SELECT * FROM cypher('navigator_graph', $Q$
        MATCH (a)-[r:HAS_ROLE]-(x)
        WHERE a.id IN $frontier
          AND (startNode(r).id + '/' + endNode(r).id + '/' + r.role) IN $roles
        RETURN DISTINCT {edge_id: id(r), edge_type: 'HAS_ROLE', kind: null, role: r.role,
                         confidence_pct: null, source_kind: null,
                         from_id: startNode(r).id, from_label: label(startNode(r)),
                         to_id: endNode(r).id, to_label: label(endNode(r)),
                         from_name: startNode(r).name, to_name: endNode(r).name}
    $Q$, payload) AS (edge agtype);

    RETURN QUERY
    SELECT * FROM cypher('navigator_graph', $Q$
        MATCH (a)-[r:RELATIONSHIP]-(x)
        WHERE a.id IN $frontier AND r.source_id IN $sources
        RETURN DISTINCT {edge_id: id(r), edge_type: 'RELATIONSHIP', kind: r.kind, role: null,
                         confidence_pct: r.confidence_pct, source_kind: r.source_kind,
                         from_id: startNode(r).id, from_label: label(startNode(r)),
                         to_id: endNode(r).id, to_label: label(endNode(r)),
                         from_name: startNode(r).name,
                         to_name: endNode(r).name}
    $Q$, payload) AS (edge agtype);

    RETURN QUERY
    SELECT * FROM cypher('navigator_graph', $Q$
        MATCH (a)-[r:MEMBER_OF]->(x)
        WHERE a.id IN $frontier AND x.id IN $firms
        RETURN DISTINCT {edge_id: id(r), edge_type: 'MEMBER_OF', kind: null, role: null,
                         confidence_pct: null, source_kind: null,
                         from_id: startNode(r).id, from_label: label(startNode(r)),
                         to_id: endNode(r).id, to_label: label(endNode(r)),
                         from_name: startNode(r).name,
                         to_name: endNode(r).name}
    $Q$, payload) AS (edge agtype);
    RETURN QUERY
    SELECT * FROM cypher('navigator_graph', $Q$
        MATCH (a:Person)-[r:WORKS_ON]->(x:Project)
        WHERE a.id IN $frontier AND x.id IN $projects
        RETURN DISTINCT {edge_id: id(r), edge_type: 'WORKS_ON', kind: null, role: r.role,
                         confidence_pct: null, source_kind: null,
                         from_id: startNode(r).id, from_label: label(startNode(r)),
                         to_id: endNode(r).id, to_label: label(endNode(r)),
                         from_name: startNode(r).name,
                         to_name: endNode(r).name}
    $Q$, payload) AS (edge agtype);
END
$$;

CREATE OR REPLACE FUNCTION graph_firm_view(seed text)
RETURNS SETOF ag_catalog.agtype
LANGUAGE plpgsql
SET search_path = public, ag_catalog
AS $$
DECLARE
    payload agtype := graph_firm_frontier(seed::jsonb, ARRAY[(seed::jsonb->>'seed')::uuid]);
BEGIN
    -- Each arm returns plain grouping columns (AGE rejects a RETURN map that
    -- mixes grouping keys with aggregates) and the SELECT wraps them into one
    -- JSON map per tie. The `(x::text)::jsonb` round-trip re-homes an agtype
    -- value into the JSON object verbatim.
    RETURN QUERY
    SELECT jsonb_build_object(
        'other_firm_id', t.other_id::text,
        'other_firm_name', t.other_name::text,
        'kind', 'adversary',
        'strength', (t.strength::text)::bigint)::text::agtype
    FROM cypher('navigator_graph', $Q$
        MATCH (a:Person)-[:MEMBER_OF]->(fa:Firm)
        WHERE fa.id = $seed
        MATCH (a)-[r:RELATIONSHIP]-(b:Person)
        WHERE r.source_id IN $sources AND r.kind = 'adverse_to'
        MATCH (b)-[:MEMBER_OF]->(fb:Firm)
        WHERE fb.id <> fa.id
        RETURN fb.id AS other_id, fb.name AS other_name, count(DISTINCT r) AS strength
    $Q$, payload) AS t(other_id agtype, other_name agtype, strength agtype);
    RETURN QUERY
    SELECT jsonb_build_object(
        'other_firm_id', t.other_id::text,
        'other_firm_name', t.other_name::text,
        'kind', 'co_counsel',
        'strength', (t.strength::text)::bigint)::text::agtype
    FROM cypher('navigator_graph', $Q$
        MATCH (a:Person)-[:MEMBER_OF]->(fa:Firm)
        WHERE fa.id = $seed
        MATCH (a)-[r:WORKS_ON]->(p:Project)
        WHERE p.id IN $projects AND r.role <> 'client'
        MATCH (m2:Person)-[r2:WORKS_ON]->(p)
        MATCH (m2)-[:MEMBER_OF]->(fb:Firm)
        WHERE m2 <> a AND fb.id <> fa.id AND r2.role <> 'client'
        RETURN fb.id AS other_id, fb.name AS other_name, count(DISTINCT p) AS strength
    $Q$, payload) AS t(other_id agtype, other_name agtype, strength agtype);
    RETURN QUERY
    SELECT jsonb_build_object(
        'other_firm_id', t.other_id::text,
        'other_firm_name', t.other_name::text,
        'kind', 'of_counsel',
        'strength', (t.strength::text)::bigint)::text::agtype
    FROM cypher('navigator_graph', $Q$
        MATCH (a:Person)-[:MEMBER_OF]->(fa:Firm)
        WHERE fa.id = $seed
        MATCH (a)-[r:RELATIONSHIP]-(b:Person)
        WHERE r.source_id IN $sources AND r.kind <> 'adverse_to'
        MATCH (b)-[:MEMBER_OF]->(fb:Firm)
        WHERE fb.id <> fa.id
        RETURN fb.id AS other_id, fb.name AS other_name, count(DISTINCT r) AS strength
    $Q$, payload) AS t(other_id agtype, other_name agtype, strength agtype);
    RETURN QUERY
    SELECT jsonb_build_object(
        'other_firm_id', t.other_id::text,
        'other_firm_name', t.other_name::text,
        'kind', 'client',
        'strength', (t.strength::text)::bigint)::text::agtype
    FROM cypher('navigator_graph', $Q$
        MATCH (a:Person)-[:MEMBER_OF]->(fa:Firm)
        WHERE fa.id = $seed
        MATCH (a)-[r:WORKS_ON]->(p:Project)
        WHERE p.id IN $projects AND r.role <> 'client'
        MATCH (c:Person)-[r2:WORKS_ON]->(p)
        MATCH (c)-[:MEMBER_OF]->(fb:Firm)
        WHERE c <> a AND fb.id <> fa.id AND r2.role = 'client'
        RETURN fb.id AS other_id, fb.name AS other_name, count(DISTINCT c) AS strength
    $Q$, payload) AS t(other_id agtype, other_name agtype, strength agtype);
END
$$;
