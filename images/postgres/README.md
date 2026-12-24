# PostgreSQL image

`ghcr.io/neon-law/navigator/postgres` is PostgreSQL 18.7 (Debian Bookworm) with Apache AGE 1.8.0, pgvector 1.0.0, and
PostGIS 3.7.0. This directory is its source and its build context: the `Containerfile`, the Apache-2.0 `LICENSE` and
`NOTICE` copied into the image, and the smoke tests under `tests/`. The directory has its own license; the repository
root's must not replace it. It replaces `ghcr.io/neon-law/neon-law-postgres` and the `neon-law/neon-law-postgres`
repository.

The recipe's `ARG` lines pin the PostgreSQL major and minor, the base image digest, and the AGE SHA-512 and pgvector
SHA-256 source checksums. PostgreSQL supplies citext, pg_trgm and full-text search. DBOS is an application dependency
and is absent from the image. AGE needs `LOAD 'age'` and `SET search_path = ag_catalog, public` on each connection; no
preload is assumed.

`age-aborted-transaction.patch` carries [apache/age#2600](https://github.com/apache/age/pull/2600). Without it, AGE
reads the catalog while it parses the `ROLLBACK` of a failed transaction. The locks it takes outlive the session, and
later sessions fail with `failed to re-find shared lock object` until the server restarts. `tests/run.sh` reproduces the
failure. The build fails once an AGE release includes the fix; remove the patch then.

The recipe pins the matching PGDG Bookworm PostGIS binary and SQL script packages for PostgreSQL 18. Their package
copyright files identify the upstream licenses. The image includes the matching PGDG source package, with the Debian
packaging and patches, under `/usr/share/source/postgis`. Applications that need spatial types require an ordered
migration to enable `postgis` in the target database after the image digest has been updated. The image provides the
extension files for both fresh and retained databases.

## Build and test locally

From the repository root:

```sh
docker build -f images/postgres/Containerfile -t navigator-postgres:local images/postgres
cd images/postgres && bash tests/run.sh navigator-postgres:local
```

`tests/run.sh` needs Docker, Cargo with Rust 1.98, curl, and a free port 8080. It creates and removes only its randomly
named container and volume. It verifies extension loading, GIN, HNSW, and spatial GiST indexes, and WGS84 geometry and
GeoJSON round trips. It also checks restart persistence, a spatial database restore, and DBOS crash recovery. The
`tests/dbos` application is a standalone Cargo project outside Navigator's workspace. Pass a published
`ghcr.io/neon-law/navigator/postgres@sha256:<digest>` to test a released image instead.

## Application graph permissions

The PostgreSQL persistence workflow runs `tests/runtime-graph-roles.sh` against the current published digest. It creates
an isolated cluster, applies native migrations and the deployment role initializer, and connects as `navigator_app` over
TCP through application admission. It exercises both migration-before-role and role-before-migration ordering, including
initializer reapplication.

Canonical wrappers derive vertices and relationship provenance from relational rows. The role proof checks new vertices
and edges, atomic refusal of forged batches, and refusal of direct AGE writes, private loaders, catalog reads, and
projection over row-security-enabled sources. It does not certify captured deployment upgrades, HTTP route
authorization, or production recovery.

## Weekly publication

[`postgres-image.yml`](../../.github/workflows/postgres-image.yml) publishes the image:

1. **When.** The workflow publishes every Sunday at 05:55 UTC. Pull requests and manual dispatches build and test
   the candidate without publishing.
2. **Bump.** The weekly run also runs [`scripts/postgres-image-bump.sh`](../../scripts/postgres-image-bump.sh), which
   moves the `ARG` pins to the newest PostgreSQL minor and base digest, Apache AGE and pgvector releases, and the paired
   PostGIS packages for the pinned major. The automerge App opens a pull request. The next weekly publication uses the
   merged recipe. Dependabot keeps the DBOS pin in `tests/dbos` in step with the workspace. A PostgreSQL major upgrade
   migrates data, so `PG_MAJOR` moves only by hand.
3. **Build.** The weekly run rebuilds without cache. The final stage holds the PostgreSQL packages and applies Debian
   updates, so each week's image carries current security fixes while the server stays at the pinned minor.
4. **Test.** AMD64 and ARM64 candidates are built and tested natively with `tests/run.sh`.
5. **Publish.** The tested candidates are promoted together without rebuilding and signed with cosign. Tags are
   `18.7-age1.8.0-vector1.0.0` (moving), `18.7-age1.8.0-vector1.0.0-YYYYMMDD`, and `18.7-age1.8.0-vector1.0.0-<commit>`.
   Consumers pin the digest, never a tag.
6. **Dogfood.** [`scripts/postgres-image-pin.sh`](../../scripts/postgres-image-pin.sh) moves every Navigator pin to the
   new digest. The automerge App opens one draft pin pull request per scheduled run, including retries. The pull request
   runs [PVC persistence and recovery](../../.github/workflows/postgres-persistence.yml) against the published digest.
   Merging the pin starts the [staging rollout and restore
   drill](../../docs/postgres-kubernetes.md#postgresql-image-updates).

The persistence workflow and the clusters pull the package anonymously. Set its visibility to public in the GHCR package
settings after its first publish.

Verify a published image's signature:

```sh
cosign verify ghcr.io/neon-law/navigator/postgres@sha256:<digest> \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com \
  --certificate-identity-regexp '^https://github.com/neon-law/navigator/\.github/workflows/postgres-image\.yml@'
```

## Pins

Every consumer pins the same digest: the server, access, backup, restore-drill, Forgejo database, and disposable spike
kustomizations; the expected digest in `postgres-persistence.yml`; the CI PostgreSQL service in `ci.yml`; and
`cli/tests/staging_manifests.rs`, which fails when they drift. Move them by hand with the same script:

```sh
scripts/postgres-image-pin.sh ghcr.io/neon-law/navigator/postgres@sha256:<digest>
```

## Run it in KIND

Local KIND and CI consume the pinned digest from `k8s/overlays/postgres-spike/kustomization.yaml`:

```sh
NAVIGATOR_KIND_DEPS_OVERLAY=k8s/overlays/kind-postgres-spike \
  navigator dev worktree-env up --runtime kind --path "$PWD"
set -a; source .devx/env; set +a
kubectl --kubeconfig .devx/kubeconfig --context "kind-$NAVIGATOR_KIND_CLUSTER" \
  -n navigator rollout status statefulset/postgres-spike --timeout=180s
kubectl --kubeconfig .devx/kubeconfig --context "kind-$NAVIGATOR_KIND_CLUSTER" \
  -n navigator port-forward service/postgres-spike :5432
```

Read the assigned loopback port from the port-forward output. This is a disposable synthetic database alongside the
existing Surreal dependency. At handoff, remove only the task-owned tier:

```sh
navigator dev worktree-env down --path "$PWD"
```

Keep the existing PostgreSQL major version, retained PVC, and installed extension versions compatible with each new
image. A major-version upgrade needs a separate migration procedure. Application PostgreSQL opt-in is independent of an
image update.
