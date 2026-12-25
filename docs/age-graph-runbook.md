# Apache AGE graph runbook

This runbook provisions the `navigator_graph` relationship graph that the conflict check reads. It is a procedure for a
human operator; nothing in it is applied automatically. **Production provisioning needs Nick's explicit go-ahead** —
staging first, then production, in that order, per [deploy-staging](../.agents/skills/deploy-staging/SKILL.md) and
[deploy-production](../.agents/skills/deploy-production/SKILL.md).

[AGE Cypher constraints](age-cypher-parity-probe.md) says how graph queries are shaped. The image facts live in
[images/postgres/README.md](../images/postgres/README.md); the retained StatefulSet in
[docs/postgres-kubernetes.md](postgres-kubernetes.md).

## 0. What you are provisioning

One Apache AGE graph, `navigator_graph`, in the existing PostgreSQL 18.7 cluster. The engine pair (PostgreSQL 18.7 + AGE
1.8.0) ships inside the digest-pinned `navigator/postgres` image — there is nothing to install at the filesystem level.
Provisioning takes four steps: extension and roles, migrations, graph parity, then the web rollout. Each step verifies
before the next begins.

PostgreSQL holds `entity_role`, `relationship`, and their AGE edges. It also holds the append-only `relationship_log`.

## 1. Extension and roles (privileged init, superuser)

Creating the extension needs superuser, and every later step (migrations, `web`) runs as a non-superuser login. The
`navigator-postgres-roles` Job is the only workload that connects as the bootstrap superuser;
`k8s/postgres/access/roles.sql` is its idempotent payload and already does everything this step needs:

- creates and converges `navigator_owner`, `navigator_app`, `navigator_backup`, `navigator_dbos`;
- `CREATE EXTENSION IF NOT EXISTS age;`;
- `GRANT USAGE ON SCHEMA ag_catalog` to the application logins;
- `ALTER ROLE ... SET session_preload_libraries = 'age'` for `navigator_owner` and `navigator_app`, so Cypher parses
  in their sessions without a shared-library restart.

```bash
kubectl --namespace navigator apply -k k8s/postgres/access
kubectl --namespace navigator wait --for=condition=complete job/navigator-postgres-roles --timeout=15m
```

Verify before moving on (psql as the superuser, or any session that reads `pg_*`):

```sql
SELECT extname, extversion FROM pg_extension WHERE extname = 'age';   -- age | 1.8.0
SELECT rolname, rolconfig FROM pg_roles
WHERE rolname IN ('navigator_owner', 'navigator_app');                -- session_preload_libraries = age
```

If the extension row is missing, the Job did not converge — read the Job's logs before continuing. Do not create the
extension by hand; the next `roles.sql` run would then converge around it and hide the divergence.

## 2. Migrations (as `navigator_owner`)

`navigator-migrate` is the one operator entrypoint for schema; it reads the same discrete `NAVIGATOR_POSTGRES_*`
variables `web` does and is carried by the app image at `/app/navigator-migrate`. The migrations that create the graph
are:

- `20261031010000_create_navigator_graph.sql` — the graph, its nine labels, property indexes, and the three loader
  functions;
- `20261031025000_graph_conflict_names_and_runtime_grants.sql` — the conflict-name frontier reader, the vertex-ensure
  function, and the runtime DML/graph grants for `navigator_app`;
- `20261031020000_create_graph_view_readers.sql` and `20261129010400_filter_graph_traversal.sql` — the expand functions,
  limited to the reading Firm. The conflict check calls `graph_lawyer_expand`.

```bash
cargo run -p store --bin navigator-migrate        # every pending migration, then verifies
```

The graph migration bootstraps the extension under IF-NOT-EXISTS semantics as a guard for environments with no
privileged init step (CI fixtures, scratch databases). In a real deployment step 1 has already created it, and the block
is a no-op. Verify:

```sql
SELECT name FROM ag_catalog.ag_graph;                                  -- navigator_graph
SELECT name FROM ag_catalog.ag_label ORDER BY name;                    -- nine labels
SELECT proname FROM pg_proc
WHERE proname IN ('graph_load_vertices', 'graph_load_edges',
                  'graph_conflict_edges', 'graph_conflict_frontier',
                  'graph_ensure_vertices', 'graph_lawyer_expand');     -- six functions
```

## 3. Verify graph parity

Use the `navigator_app` login and its [PostgreSQL connection settings](postgres-kubernetes.md#application-admission).

```bash
hudson ops postgres graph parity
```

## 4. Staging, then production

`web` writes and reads `entity_role`, `relationship`, `project_reference`, `disclosure`, and `relationship_log` in
PostgreSQL, and the conflict check walks their edges in `navigator_graph`. Roll `web` after steps 1–3 are done.

Run staging first: seed the sample matters, open matters through the real flows, and watch the conflict findings on the
pre-matter checks (the intake walk, project conflict scans). Then run production, with Nick's go-ahead, in the same
order: roles Job, migrations, graph parity, web rollout.

## 5. Recovery

An unusable PostgreSQL fails the write and the check loudly. That is the designed behavior, not a fault to route around.

If the problem is the AGE *data* rather than the relational rows, rebuild the projection with the migration login, which
also verifies it:

```bash
hudson ops postgres graph rebuild
```

The projection is a derived copy of the relational rows. The conflict check reads edges by id, and a rebuild renumbers
them.

## 6. PostgreSQL major upgrades

Use the [major-upgrade runbook](postgres-kubernetes.md#postgresql-major-upgrades) in copy mode with AGE 1.8.0. Prepare
AGE in each graph database before `pg_upgrade`, then run the release's finish SQL. `age_finish_pg_upgrade()` resolves
target catalog OIDs. Keep the source directory for rollback until database, extension, and graph verification pass.

Native logical recovery checks the target's label IDs before copying raw graph rows. A target with different label IDs
requires a verified remap.

## 7. What this runbook does not do

- It does not apply anything to production. Every production step above is a human decision with Nick's go-ahead.
- It does not provision the AGE extension on an image without the AGE recipe. Verify the deployment runs a digest-pinned
  image built from `images/postgres/`.
