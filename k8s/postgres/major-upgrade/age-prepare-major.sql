-- Apache AGE 1.8 finishes the namespace remap using this backup relation.
-- AGE 1.6 on the source server has no preparation function. Run only on the
-- offline upgrade copy, with graph writers fenced.
\set ON_ERROR_STOP on
BEGIN;
CREATE TABLE public._age_pg_upgrade_backup AS
SELECT g.graphid AS old_graphid, g.name AS graph_name, n.nspname AS namespace_name
FROM ag_catalog.ag_graph g JOIN pg_catalog.pg_namespace n ON n.oid = g.namespace::oid;
DO $$
BEGIN
    IF (SELECT count(*) FROM public._age_pg_upgrade_backup) <>
       (SELECT count(*) FROM ag_catalog.ag_graph) THEN
        RAISE EXCEPTION 'An AGE graph namespace is missing';
    END IF;
END
$$;
ALTER TABLE ag_catalog.ag_graph ALTER COLUMN namespace TYPE oid USING namespace::oid;
COMMIT;
