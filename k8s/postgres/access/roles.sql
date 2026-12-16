-- Least-privilege login roles for the `navigator` database.
--
-- Idempotent: every run converges roles, ownership, and grants to this file,
-- and sets each password from its mounted Secret. Re-running it after a
-- Secret update is the rotation step. Run by the `navigator-postgres-roles`
-- Job as the bootstrap superuser, the only caller that needs that role.
--
--   navigator_owner   migration login; owns the database, schema objects and DDL
--   navigator_app     runtime login for `web`; row reads and writes only
--   navigator_backup  REPLICATION login for base backups and WAL streaming only
--   navigator_dbos    DBOS durable-execution login; owns only the `dbos` schema
--   navigator_archive read-only Iceberg archive login; reads every relation
--
-- The DBOS login converges only once its password Secret is mounted, so the Job
-- runs unchanged for a deployment that has not added it. It has no rights on
-- `public`, and no application login has rights on `dbos`. It holds CREATE on
-- the database because the SDK's own migration runs
-- `CREATE SCHEMA IF NOT EXISTS dbos`, and PostgreSQL checks that right before it
-- checks whether the schema exists.
-- Apache AGE is provisioned here, in this superuser init path: creating the
-- extension needs superuser, and the `navigator-migrate` Job (and every graph
-- query path) runs as a non-superuser login. Cypher() parses only in sessions
-- with AGE's library loaded, so each application login preloads it for its
-- own sessions. Forgejo's database and role are separate and
-- untouched.

\set ON_ERROR_STOP on
-- A failed statement must never echo a password into the Job log or the
-- server log.
\set VERBOSITY terse
\set SHOW_CONTEXT never
-- Production defaults to its retained database; an owned local creator passes
-- a separately validated unique identifier to this same role initializer.
\if :{?navigator_database}
\else
\set navigator_database navigator
\endif
SET log_min_error_statement = panic;
SET log_statement = 'none';
SET password_encryption = 'scram-sha-256';

-- Serialize this convergence within the target database. The bootstrap role
-- owns the shipped extensions. If any update or grant fails, keep the previous
-- extension versions and grants together.
BEGIN;
SELECT pg_advisory_xact_lock(hashtext('navigator postgres roles'));
CREATE EXTENSION IF NOT EXISTS age;
CREATE EXTENSION IF NOT EXISTS vector WITH SCHEMA public;
CREATE EXTENSION IF NOT EXISTS postgis WITH SCHEMA public;
DO $$
DECLARE shipped RECORD;
BEGIN
    FOR shipped IN
        SELECT name, default_version, installed_version
        FROM pg_available_extensions
        WHERE name IN ('age', 'vector', 'postgis')
          AND installed_version IS DISTINCT FROM default_version
        ORDER BY name
    LOOP
        EXECUTE format('ALTER EXTENSION %I UPDATE TO %L', shipped.name, shipped.default_version);
    END LOOP;
END;
$$;

\set owner_password `cat /etc/navigator/postgres/migrator/password`
\set app_password `cat /etc/navigator/postgres/app/password`
\set backup_password `cat /etc/navigator/postgres/backup/password`

SELECT format('CREATE ROLE %I', role)
FROM unnest(ARRAY['navigator_owner', 'navigator_app', 'navigator_backup']) AS role
WHERE NOT EXISTS (SELECT FROM pg_roles WHERE rolname = role)
\gexec

ALTER ROLE navigator_owner WITH LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS
  CONNECTION LIMIT 5 PASSWORD :'owner_password';
ALTER ROLE navigator_app WITH LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS
  CONNECTION LIMIT 40 PASSWORD :'app_password';
ALTER ROLE navigator_backup WITH LOGIN REPLICATION NOSUPERUSER NOCREATEDB NOCREATEROLE NOBYPASSRLS
  CONNECTION LIMIT 4 PASSWORD :'backup_password';

-- The migration login owns the database, so PostgreSQL 15+'s
-- `pg_database_owner` hands it the `public` schema. Nobody else may connect
-- or create temporary tables unless granted below.
ALTER DATABASE :"navigator_database" OWNER TO navigator_owner;
REVOKE ALL ON DATABASE :"navigator_database" FROM PUBLIC;
GRANT CONNECT ON DATABASE :"navigator_database" TO navigator_app;
REVOKE ALL ON SCHEMA public FROM PUBLIC;
GRANT USAGE ON SCHEMA public TO navigator_app;

-- The AGE relationship graph: the extension's `ag_catalog` is readable by the
-- migration and runtime logins; graph DDL and the loader helpers stay with the
-- migration login (the graph migration owns them, and execute on the loaders
-- is revoked from PUBLIC). AGE's parser hook must be in the library preload of
-- any session that parses Cypher, so both logins preload it per session.
GRANT USAGE ON SCHEMA ag_catalog TO navigator_owner, navigator_app;
-- The graph migration's idempotence guard reads ag_graph as the migration
-- login; AGE's own runtime catalog access is in-process and needs no SQL
-- grants, so the runtime login never reads the catalog tables (the
-- least-privilege proof refuses them to it).
GRANT SELECT ON ALL TABLES IN SCHEMA ag_catalog TO navigator_owner;
-- Converge drift: an ag_catalog table read left over from an earlier
-- iteration of this file is revoked, so the runtime login holds schema USAGE
-- only (the least-privilege proof refuses catalog reads to it).
REVOKE ALL ON ALL TABLES IN SCHEMA ag_catalog FROM navigator_app;
ALTER ROLE navigator_owner IN DATABASE :"navigator_database" SET session_preload_libraries = 'age';
ALTER ROLE navigator_app IN DATABASE :"navigator_database" SET session_preload_libraries = 'age';

-- Canonical graph helpers execute as the non-superuser migration owner.
-- The application keeps SELECT only on AGE labels; it never gains raw Cypher
-- mutation, graph clearing, or access to the private loader implementations.
DO $$
DECLARE object RECORD; signature TEXT;
BEGIN
    IF to_regnamespace('navigator_graph') IS NOT NULL THEN
        ALTER SCHEMA navigator_graph OWNER TO navigator_owner;
        FOR object IN SELECT c.oid::regclass AS name,c.relkind FROM pg_class c
            WHERE c.relnamespace='navigator_graph'::regnamespace AND c.relkind IN ('r','p','v','m','f','S')
              -- Extension members stay owned by their extension; table-owned
              -- sequences move with ALTER TABLE, never through a separate ALTER.
              AND NOT EXISTS (
                  SELECT FROM pg_depend d WHERE d.classid='pg_class'::regclass
                    AND d.objid=c.oid AND d.deptype IN ('e','a','i')
              ) LOOP
            EXECUTE format('ALTER %s %s OWNER TO navigator_owner',
                CASE WHEN object.relkind='S' THEN 'SEQUENCE' ELSE 'TABLE' END,object.name);
        END LOOP;
        GRANT USAGE ON SCHEMA navigator_graph TO navigator_owner,navigator_app;
        GRANT SELECT ON ALL TABLES IN SCHEMA navigator_graph TO navigator_app;
        REVOKE INSERT,UPDATE,DELETE,TRUNCATE,REFERENCES,TRIGGER ON ALL TABLES IN SCHEMA navigator_graph FROM navigator_app;
    END IF;
    FOREACH signature IN ARRAY ARRAY['public.graph_ensure_vertices(text,text)',
        'public.graph_load_edges(text,text)'] LOOP
        IF to_regprocedure(signature) IS NOT NULL THEN
            EXECUTE format('GRANT EXECUTE ON FUNCTION %s TO navigator_app',signature::regprocedure);
        END IF;
    END LOOP;
    FOREACH signature IN ARRAY ARRAY['public.graph_load_vertices(text,text)','public.graph_load_edges_raw(text,text)',
        'public.graph_ensure_vertices_raw(text,text)','public.graph_clear_navigator()',
        'public.graph_canonical_vertex(text,jsonb)','public.graph_canonical_edge(text,jsonb)',
        'public.graph_require_unfiltered_sources()','public.graph_insert_canonical_edge(text,jsonb)'] LOOP
        IF to_regprocedure(signature) IS NOT NULL THEN
            EXECUTE format('REVOKE ALL ON FUNCTION %s FROM PUBLIC, navigator_app',signature::regprocedure);
        END IF;
    END LOOP;
END;
$$;

-- Graph migrations can precede role creation on a fresh native tier.
-- Converge their existing runtime read grants when the role is created later.
-- Mutation-loader and graph-clearing privileges are unchanged.
DO $$
DECLARE signature TEXT;
BEGIN
    IF to_regnamespace('navigator_graph') IS NOT NULL THEN
        GRANT USAGE ON SCHEMA navigator_graph TO navigator_app;
        GRANT SELECT ON ALL TABLES IN SCHEMA navigator_graph TO navigator_app;
        FOREACH signature IN ARRAY ARRAY[
            'public.graph_view_seed(text)',
            'public.graph_project_attach(text)',
            'public.graph_project_expand(text)',
            'public.graph_lawyer_expand(text)',
            'public.graph_firm_view(text)',
            'public.graph_conflict_frontier(text)',
            'public.graph_conflict_edges(text)'
        ] LOOP
            IF to_regprocedure(signature) IS NOT NULL THEN
                EXECUTE format('GRANT EXECUTE ON FUNCTION %s TO navigator_app', signature::regprocedure);
            END IF;
        END LOOP;
    END IF;
END
$$;

-- Converge the validated merge projector when roles are initialized after migrations.
DO $$
BEGIN
    IF to_regprocedure('public.graph_merge_person(uuid,uuid)') IS NOT NULL THEN
        GRANT EXECUTE ON FUNCTION public.graph_merge_person(UUID,UUID) TO navigator_app;
    END IF;
END;
$$;

-- A Person's email is `citext` (case-insensitive equality and uniqueness).
-- The extension is trusted, so the migration also creates it when absent.
CREATE EXTENSION IF NOT EXISTS citext;
-- The People directory's substring filters ride trigram indexes; also trusted.
CREATE EXTENSION IF NOT EXISTS pg_trgm;

-- Objects created before these roles existed (by the bootstrap superuser)
-- move to the migration login. Extension members stay with their extension,
-- and owned sequences follow their table.
SELECT format('ALTER TABLE %s OWNER TO navigator_owner', c.oid::regclass)
FROM pg_class AS c
JOIN pg_namespace AS n ON n.oid = c.relnamespace
WHERE n.nspname = 'public'
  AND c.relkind IN ('r', 'p', 'v', 'm', 'f', 'S')
  AND c.relowner <> 'navigator_owner'::regrole
  AND NOT EXISTS (
    SELECT FROM pg_depend AS d
    WHERE d.classid = 'pg_class'::regclass
      AND d.objid = c.oid
      AND d.deptype IN ('e', 'a', 'i')
  )
\gexec

SELECT format('ALTER ROUTINE %s OWNER TO navigator_owner', p.oid::regprocedure)
FROM pg_proc AS p
JOIN pg_namespace AS n ON n.oid = p.pronamespace
WHERE n.nspname = 'public'
  AND p.proowner <> 'navigator_owner'::regrole
  AND NOT EXISTS (
    SELECT FROM pg_depend AS d
    WHERE d.classid = 'pg_proc'::regclass
      AND d.objid = p.oid
      AND d.deptype = 'e'
  )
\gexec

-- Runtime rows: read and write, never DDL, TRUNCATE, or REFERENCES. Append-only
-- tables keep their own refusal triggers.
GRANT SELECT, INSERT, UPDATE, DELETE ON ALL TABLES IN SCHEMA public TO navigator_app;
-- Coordinate-system definitions are extension data, not application rows.
REVOKE INSERT, UPDATE, DELETE ON TABLE public.spatial_ref_sys FROM navigator_app;
DO $$
BEGIN
    IF to_regclass('public.astrocartography_reference_geometry') IS NOT NULL THEN
        REVOKE INSERT, UPDATE, DELETE ON TABLE public.astrocartography_reference_geometry FROM navigator_app;
    END IF;
END
$$;
GRANT USAGE, SELECT ON ALL SEQUENCES IN SCHEMA public TO navigator_app;
ALTER DEFAULT PRIVILEGES FOR ROLE navigator_owner IN SCHEMA public
  GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO navigator_app;
ALTER DEFAULT PRIVILEGES FOR ROLE navigator_owner IN SCHEMA public
  GRANT USAGE, SELECT ON SEQUENCES TO navigator_app;

-- Migration bookkeeping belongs to the migration login alone.
SELECT format('REVOKE ALL ON TABLE %I FROM navigator_app', relname)
FROM pg_class
WHERE relnamespace = 'public'::regnamespace
  AND relname IN ('_sqlx_migrations', 'schema_migrations', 'firm_namespace_move')
\gexec

-- Initial authority is metadata, not runtime-writable application data. This
-- runs after all general and default grants, including role creation after DDL.
DO $$
BEGIN
    IF to_regprocedure('public.protect_database_origin_runtime(regrole)') IS NOT NULL THEN
        PERFORM public.protect_database_origin_runtime('navigator_app'::regrole);
    END IF;
END
$$;

-- The DBOS login, when its Secret is mounted. `optional: true` on the volume
-- leaves the file absent otherwise, and an empty password skips this block.
\set dbos_password `cat /etc/navigator/postgres/dbos/password 2>/dev/null`
SELECT :'dbos_password' <> '' AS dbos_login \gset
\if :dbos_login
SELECT 'CREATE ROLE navigator_dbos'
WHERE NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'navigator_dbos')
\gexec
-- Each `web` pod's DBOS executor holds a pool of up to 10. Production runs two
-- replicas and a rolling update surges a third, whose executor must connect
-- before an old pod drains; 20 left the surge pod crash-looping.
ALTER ROLE navigator_dbos WITH LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS
  CONNECTION LIMIT 30 PASSWORD :'dbos_password';
GRANT CONNECT, CREATE ON DATABASE :"navigator_database" TO navigator_dbos;
CREATE SCHEMA IF NOT EXISTS dbos AUTHORIZATION navigator_dbos;
ALTER SCHEMA dbos OWNER TO navigator_dbos;
REVOKE ALL ON SCHEMA dbos FROM PUBLIC;
REVOKE ALL ON SCHEMA dbos FROM navigator_owner, navigator_app, navigator_backup;
REVOKE ALL ON SCHEMA public FROM navigator_dbos;
\endif

-- The archive login, when its Secret is mounted. The DBOS Archives schedule in
-- `web` signs in as it to export the whole `navigator` and `forgejo` databases
-- to Iceberg: application tables, `dbos`, AGE's catalogs and graph, the
-- migration ledger, sequences, and large objects. `pg_read_all_data` grants
-- SELECT on every relation and USAGE on every schema without per-object grants,
-- so a new migration or a DBOS or Forgejo upgrade never leaves a relation it
-- cannot read. It writes nothing, owns nothing, and cannot run DDL.
\set archive_password `cat /etc/navigator/postgres/archive/password 2>/dev/null`
SELECT :'archive_password' <> '' AS archive_login \gset
\if :archive_login
SELECT 'CREATE ROLE navigator_archive'
WHERE NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'navigator_archive')
\gexec
ALTER ROLE navigator_archive WITH LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS
  CONNECTION LIMIT 4 PASSWORD :'archive_password';
GRANT pg_read_all_data TO navigator_archive;
GRANT CONNECT ON DATABASE :"navigator_database" TO navigator_archive;
-- Forgejo's database lives on this server. When it exists, the archive reads
-- it as the same login; `forgejo/database.sql` grants the same right when the
-- Forgejo database is created after this login.
SELECT 'GRANT CONNECT ON DATABASE forgejo TO navigator_archive'
WHERE EXISTS (SELECT FROM pg_database WHERE datname = 'forgejo')
\gexec
\endif

COMMIT;
