# PostgreSQL test fixtures

Task-owned KIND teardown removes only its own resources. Repeated startup verifies the same database and durable history
rather than truncating it; retained or partially initialized history requires explicit recovery.

## The PostgreSQL fixture

PostgreSQL is the storage authority, so tests exercise it directly. The fixture is one disposable container of the
pinned `navigator/postgres` image on loopback port 25432, with `store/postgres/schema.sql` applied. Tests read the port
from `NAVIGATOR_TEST_POSTGRES_PORT`; every PostgreSQL-backed test fails when the port is missing, through
`store::test_support::postgres_test_port`. Start the fixture locally the way CI does (the `start PostgreSQL for covered
journal tests` step in `.github/workflows/ci.yml`):

```bash
docker run -d --name test-postgres --shm-size=1g -p 127.0.0.1:25432:5432 \
  -e POSTGRES_PASSWORD=synthetic -e POSTGRES_DB=smoke \
  ghcr.io/neon-law/navigator/postgres@sha256:0e2bfda88a5f7f06e4ef26a6bed48637f3b20e14a3ecd3912ccceb7ba770603f \
  postgres -c fsync=off -c synchronous_commit=off -c full_page_writes=off \
  -c max_locks_per_transaction=1024
docker exec -i test-postgres psql -U postgres -d smoke -v ON_ERROR_STOP=1 < store/postgres/schema.sql
```

Each test builds the schema in one transaction that takes about 4,000 locks. With PostgreSQL's default lock table,
several tests at once fail with `out of shared memory`, so the server starts with a larger one. Building one vector
index can take 128 MB of `/dev/shm`, so the container allows 1 GB for tests that build them together.

The shared unit-test server hosts isolated test databases. `PostgresFixture::create` uses the native creation capability
and embedded migrations to record a fresh [Database Origin](glossary/database-origin.md) before any data. It writes no
captured-import completion receipts. Its consuming cleanup drops only that owned resource. Explicit capture-target and
unactivated fixtures retain their separate admission contracts. These fixtures do not certify Kubernetes role
boundaries, production cutover, or recovery.

### DBOS workflow tests

Set `NAVIGATOR_TEST_POSTGRES_PORT` to the test server port. Run the entire DBOS application test binary with:

```sh
cargo nextest run --locked -p workflows-service --test dbos
```

Each case owns its database. Tests that launch application work in new tasks run the worker in a child process with that
database in its connection settings. The PostgreSQL image smoke test also kills and restarts the standalone DBOS worker
between a business write and its checkpoint.

## Fresh KIND application tiers

The fresh local KIND tier is distinct from the focused unit-test server above. Hudson creates a unique PostgreSQL
database and records its [Database Origin](glossary/database-origin.md) before seeding through admitted accessors. It
provisions TLS and application, migration, DBOS, and archive roles. The web process hosts DBOS workflows.

```bash
cargo run -p hudson -- dev worktree-env up --runtime kind --path "$PWD"
set -a; source .devx/env; set +a
```

Build the Dioxus client from the same checkout as the web server before running a hydrated browser test. The command
stages the generated client in the ignored `server/public/dioxus` directory.

```bash
cargo run -p hudson -- dev build-webapp
cargo run -p neon
```

Private `.devx/postgres/env` and `.devx/env` bind the application and host helpers to that exact database. The CA stays
in `.devx/postgres/ca.crt`; server keys remain with PostgreSQL. The owned KIND node exposes the TLS NodePort on
loopback, while its verified node-facing ingress rule and database credentials remain required. Repeated starts verify
the namespace and database identity. Unknown or partial authority is never relabeled as a fresh database.

The full native development harness uses existing capturing providers only under its guarded embedded Dev, CI, and
simulated-matter configuration. Those captures neither send external effects nor certify live-provider behavior. A
successful fixture or local startup is not retained-work handover or recovery acceptance.

## Native browser gates

Pull requests that change rendered surfaces run the browser suites against the PR merge commit in an owned quickstart
tier. The required CI result includes the browser result. The JUnit report and retry log are available as PR artifacts.

Release integration uses the same suites against the exact built application image as nonroot. It also requires native
admission and persisted DBOS workflow replay across host and image restart. Both gates use owned PostgreSQL fixtures for
their independent practice previews.

## Run tests

Run the workspace suite against the disposable PostgreSQL server.

```sh
cargo nextest run --workspace
```

A package-filtered `webapp` run needs the crate's `server` feature. A workspace nextest invocation already compiles
`webapp` through dependents that enable it; running the crate alone does not:

```sh
cargo nextest run -p webapp --features server
```

## CI

The Rust coverage job provisions PostgreSQL and sets `NAVIGATOR_TEST_POSTGRES_PORT`. `dev browser-e2e` passes that
variable through, and uses `25432` when it is unset. The KIND gate exercises the browser and accessibility suites.
Marking a draft pull request ready starts the Rust suite.
