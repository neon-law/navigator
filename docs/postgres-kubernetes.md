# PostgreSQL on Kubernetes

These overlays run Navigator's PostgreSQL database. The release workflow applies the server, client roles, and
migrations before Forgejo or Navigator workloads. Ordinary application and worker startup require completed PostgreSQL
authority history. Explicit captured import and recovery commands retain their compatibility connections.

| Overlay | Applies | When |
| --- | --- | --- |
| `examples/deploy/k8s/gke/postgres/<env>` | PostgreSQL, backups (100 GiB), weekly drill | Before app and Forgejo |
| `examples/deploy/k8s/gke/postgres/access/<env>` | Navigator client roles | After server readiness |
| `examples/deploy/k8s/gke/postgres/migrate/<env>` | `navigator-migrate` Job | After roles, before workloads |
| `examples/deploy/k8s/gke/postgres/admission/<env>` | Application readiness Job | Before application rollout |
| `examples/deploy/k8s/gke/postgres/mirror/<env>` | `navigator-postgres-mirror-reconcile` Job | Explicit operator use |
| `examples/deploy/k8s/gke/postgres/restore-drill/<env>` | Point-in-time restore drill Job | On demand |
| `k8s/overlays/kind-postgres-persistence` | Server only (1 GiB) | Synthetic persistence and TLS tests |
| `k8s/overlays/kind/forgejo` | Server, roles, Forgejo, runner | [`dev forgejo up`](forgejo-kind.md) |

Production renders the same objects as staging, data-claim size included; a manifest test holds the two equal. Render
any overlay with `kubectl kustomize <overlay>`.

[`postgres-cnpg.md`](postgres-cnpg.md) moves a deployment from this StatefulSet onto the CloudNativePG Cluster
`navigator-pg` with `hudson ops postgres-cnpg`. After that switchover `hudson ops ship` skips the server stage above.

## Manual commands

The public overlays carry the placeholder namespace `navigator`, in each object's `namespace:` and in the Service host
`navigator-postgres.navigator.svc.cluster.local`. `hudson ops ship` replaces both with the row's
`NAVIGATOR_K8S_NAMESPACE`. A manual command makes the same replacement before it applies; otherwise kubectl refuses the
objects with `the namespace from the provided object "navigator" does not match`. Set the row's namespace and define
`place` once per shell; every command below uses both:

```bash
NS=<namespace>
place() { sed -e "s/namespace: navigator/namespace: $NS/g" -e "s/navigator\.svc\.cluster\.local/$NS.svc.cluster.local/g"; }
```

## Server and storage

The shared StatefulSet consumes the published compatibility image digest. GKE uses a dedicated regional balanced PD CSI
StorageClass with delayed binding, expansion, and `Retain` reclaim policy. Both claim retention policies are `Retain`.
Pod replacement, scaling to zero, and StatefulSet recreation reuse `data-navigator-postgres-0`. Deleting that PVC
releases its disk; reattachment requires a deliberate recovery procedure. Never delete the namespace or PVC as part of a
rollout. Shrinking is unsupported.

Every hosted row runs a 100 GiB data claim. The size has one definition, the base `volumeClaimTemplates` in
`k8s/postgres/postgres.yaml`; the GKE overlays add only the StorageClass, and the KIND overlays patch it down to 1 GiB.

A StatefulSet's claim template is immutable, so `kubectl apply` cannot grow it on a live row. `hudson ops ship` handles
that in its PostgreSQL step, before the apply. It derives each claim name from the rendered template
(`data-navigator-postgres-0`), compares the live template and claim sizes with the rendered one, and prints each action:

1. `kubectl patch pvc data-navigator-postgres-0` raises a smaller claim's request to 100 GiB. The CSI driver grows the
   disk and filesystem online; the pod keeps running.
2. When the live template is smaller, `kubectl delete statefulset navigator-postgres --cascade=orphan` removes only the
   StatefulSet object. The pod and claims stay.
3. The apply recreates the StatefulSet with the new template, and the controller adopts the running pod and its claim.

A converged row prints `nothing to grow`. A live template larger than the rendered one stops the release. `--dry-run`
prints the same plan and skips the PostgreSQL diff when a recreate is due, because the server-side diff would refuse the
template change. Confirm the result with `kubectl get pvc data-navigator-postgres-0`: `CAPACITY` reads `100Gi` once the
resize finishes.

The runtime is non-root with a read-only root filesystem, data/socket/temp volumes, resource limits, probes, and a
120-second shutdown grace period. The image uses SIGINT for fast shutdown and checkpointing. Avoid force deletion; wait
for clean disk detach.

This is one primary. Regional disk replication does not supply database replication or automatic PostgreSQL failover.
The retained PVC protects against pod rescheduling, not against disk loss or corruption; backups below cover that.

## Access: TLS, roles, and secrets

TCP access requires TLS and SCRAM. Local administration uses socket peer authentication. Only namespace-local pods
labeled `navigator.neonlaw.org/postgres-client: "true"` may connect. Every client uses `sslmode=verify-full` against the
namespace-qualified Service name, which the `navigator-postgres-client` ConfigMap carries as `host`; the server
certificate's SAN must include `navigator-postgres.<namespace>.svc.cluster.local`.

The `navigator-postgres-roles` Job converges the login roles in `k8s/postgres/access/roles.sql`. It is the only workload
that signs in as the bootstrap superuser.

| Login | Used by | May |
| --- | --- | --- |
| `navigator_owner` | Migration Job, Mirror Backfill | Own the database and schema, run DDL, rebuild the graph |
| `navigator_app` | `web`, worker, mirror Job | Connect; `SELECT`, `INSERT`, `UPDATE`, `DELETE` rows and use sequences |
| `navigator_backup` | WAL archive, base backups | `REPLICATION` only; no database privileges |
| `navigator_dbos` | `web` with DBOS on | Own `dbos`; database `CONNECT` and `CREATE`; nothing on `public` |
| `navigator_archive` | `web` with Archives on DBOS | `pg_read_all_data`; `CONNECT` on both databases; no writes |

`PUBLIC` loses its default database and schema rights. The runtime login cannot create, alter, or truncate objects and
cannot read the migration bookkeeping tables. The owner and app logins have AGE schema `USAGE`; the owner can read its
catalog tables, while direct catalog-table `SELECT` is revoked from the app. No application login has rights on `dbos`.
The DBOS login holds database `CREATE` because its SDK runs `CREATE SCHEMA IF NOT EXISTS dbos` on every launch, and
PostgreSQL checks that right first. It exists only once its Secret does. Forgejo's database and login are separate
([`forgejo-deployment.md`](forgejo-deployment.md)). The Job runs `roles.sql` with terse errors and server statement
logging off, so a failure never prints a password. It is deleted an hour after it finishes; re-applying the overlay
re-runs it.

Each environment provisions its own material through `hudson ops secrets apply --service postgres`
([`deployment-secrets.md`](deployment-secrets.md)). The PostgreSQL service file always carries the bootstrap password
and server certificate. It adds the four client keys as a set. Each projects to mounted-file Secrets only:

| Secret | Keys | Mounted by |
| --- | --- | --- |
| `navigator-postgres-auth` | `password` | Server, roles Job |
| `navigator-postgres-tls` | `tls.crt`, `tls.key` | Server |
| `navigator-postgres-app` | `password`, `ca.crt` | `web`, worker, readiness Job, mirror Job, roles Job |
| `navigator-postgres-migrator` | `password`, `ca.crt` | `navigator-migrate`, roles Job |
| `navigator-postgres-backup` | `password`, `ca.crt` | WAL archive, base backups, roles Job |
| `navigator-postgres-dbos` | `password`, `ca.crt` | `web` (DBOS opt-in), roles Job (optional mount) |
| `navigator-postgres-archive` | `password`, `ca.crt` | `web` (Archives opt-in), roles Job (optional mount) |

`navigator-postgres-dbos` comes from the optional `NAVIGATOR_POSTGRES_DBOS_PASSWORD`, which needs the client set for its
CA bundle. The roles Job converges the `navigator_dbos` login only when that Secret exists. `navigator-postgres-archive`
and the `navigator_archive` login follow the same rule with `NAVIGATOR_POSTGRES_ARCHIVE_PASSWORD`.

None of these values enters the `envFrom` deployment Secret. A pod mounts only its own login, plus the CA bundle.

### `web` connection

Every deployment's `web` connects to PostgreSQL. `ops ship` adds
`examples/deploy/k8s/gke/postgres/web/web-postgres.yaml` after `web-env.yaml`. It gives `web` the
`NAVIGATOR_POSTGRES_HOST`, `PORT`, `DATABASE`, `SSLMODE` (`verify-full`), `ROOT_CERT`, and `USER` (`navigator_app`)
values inline, the password from `navigator-postgres-app`, a read-only mount of only that Secret's `ca.crt`, and the
client label. With the variables present, `web` imports the legacy journal before serving and logs `legacy journal
import completed` ([`firm-journal.md`](firm-journal.md)).

### DBOS connection

The web application hosts DBOS. The deployment mounts the `navigator-postgres-dbos` Secret for the dedicated login and
CA. The DBOS connection uses `verify-full` TLS. See [DBOS durability](dbos-durability.md) for executor ownership and
recovery.

### Migration Job

`k8s/postgres/migrate/migrate-job.yaml` runs the release image's `/app/navigator-migrate`, with no arguments, as
`navigator_owner`. It reads the same `NAVIGATOR_POSTGRES_*` variables `web` reads. The image is the placeholder
`navigator-migrate`, pinned to the release at apply time. A failure is not retried. The command lives only in that file.

### Application admission

`ops ship` runs the release-pinned PostgreSQL readiness Job after Forgejo and before the application rollout. Readiness
verifies the database's native origin or completed application history and required ownership receipts. A failed or
timed-out Job blocks the rollout.

```bash
hudson ops postgres ready --json
```

### Rotation

Changing a Secret does not change a role's password. Rotate one environment at a time:

1. Update the value in that environment's encrypted PostgreSQL service file and run
   `hudson ops secrets apply --deployment <name> --service postgres`. On a row rolled from its published record, pipe
   the new value to `hudson ops secrets set <name> --project-id <project> <KEY> --service postgres` and run `hudson ops
   secrets apply --deployment <name> --project-id <project> --service postgres`.
2. Re-apply the environment's PostgreSQL overlay; the roles Job sets every password from its Secret.
3. Restart the clients of the rotated login (`web` through `ops ship --restart-only`, or the WAL archive pod).

The bootstrap password is changed with `ALTER ROLE postgres` over the local socket, then stored the same way. Rotating
one environment never touches the other: each has its own encrypted file, Secret Manager project, and namespace.

## Backups and point-in-time recovery

Backups go to the deployment's own bucket under `<namespace>/<archive>/`, where `<archive>` is the
`navigator-postgres-archive` ConfigMap's `name`, one per PostgreSQL major (`navigator-postgres-pg18`). Physical backups
and WAL restore only into the major that wrote them. The bucket name is a deployment coordinate: `hudson ops gcp setup`
creates `<project>-postgres-backups`, and the operator records it as the `navigator-postgres-backup-target` ConfigMap
(`bucket` key). Setup grants two Kubernetes service accounts on that bucket, and nothing else; neither has a Workload
Identity annotation, because setup grants each KSA principal directly:

| Account | Storage roles | Can |
| --- | --- | --- |
| `navigator-postgres-backup` | Object Creator, Viewer; Object User on `*.partial` | Create, read, replace `.partial` |
| `navigator-postgres-restore-reader` | Object Viewer | Read and list |

Cloud Storage replaces an object by deleting its live generation, so without `storage.objects.delete` the backup account
can neither delete nor overwrite a base backup or a finished WAL segment. The Object User grant is conditioned on object
names ending in `.partial`, because the uploader re-copies the in-progress segment as it grows.

- **WAL archive.** `navigator-postgres-wal-archive` streams WAL with `pg_receivewal --synchronous` through the physical
  replication slot `navigator_wal_archive` into a retained spool claim. Its uploader copies each finished segment to
  `wal/`, and the in-progress `.partial` segment whenever it changes, every 60 seconds. The server caps WAL held for a
  stalled slot at `max_slot_wal_keep_size=4GB`. Past that cap PostgreSQL invalidates the slot
  (`pg_replication_slots.wal_status = 'lost'`; `READ_REPLICATION_SLOT` reports it as a never-used slot, so the receiver
  reads `wal_status`). The receiver then recovers on its own: it logs `postgres_wal_slot_invalidated`, waits up to 15
  minutes for the uploader to drain finished segments and the last `.partial`, removes the `.partial`, drops and
  recreates the slot, logs `postgres_wal_gap` with the unarchived LSN range, and resumes streaming. The uploader then
  records the gap as a `gap/<epoch>` object. Point-in-time recovery into the gap is impossible; recovery after it starts
  from the next base backup, the daily one or one an operator starts with
  `kubectl create job --from=cronjob/navigator-postgres-base-backup`. A spool the uploader cannot drain logs
  `postgres_wal_slot_recovery_blocked`, and the receiver retries on restart.
- **Base backups.** `navigator-postgres-base-backup` runs daily at 09:30 UTC. It takes a compressed tar backup with
  streamed WAL (`pg_basebackup --wal-method=stream`), uploads it to `base/<UTC stamp>/`, and writes `_COMPLETE` last.
  Every base object and its marker require a new object key. An existing object stops publication. The marker binds a
  SHA-256 inventory of the base files. The drill verifies the inventory and files before recovery. Older backups with a
  stamp-only marker remain readable. A backup without a completion marker is incomplete.
- **Scratch sizes.** The base backup's per-run 50 GiB claim holds the gzip-compressed backup, not the 100 GiB volume,
  and the 10 GiB WAL spool sits above the 4 GB slot cap. Grow the backup claim when a compressed backup nears 50 GiB;
  the restore drill's 100 GiB claim holds the download and the restored data, so grow it then too.
- **Alerts.** `navigator-postgres-backup-health` runs every 10 minutes under the backup identity. It lists object
  metadata only and fails, naming each problem in its termination message, when no `base/*/_COMPLETE` is younger than 26
  hours, no `wal/` object is younger than 30 minutes, a `gap/` object is newer than the newest `_COMPLETE`, or the
  bucket cannot be read. The web application's `PostgresBackupMonitor` DBOS workflow checks every 10 minutes and posts
  those problems to `SLACK_OPS_CHANNEL_ID`. It also posts when slot `navigator_wal_archive` is missing, inactive, or not
  `reserved`, when a base backup Job failed in 26 hours, when the newest completed weekly drill in the last 8 days
  failed, when the `receive` container restarted in the last hour, when the probe has not run in 30 minutes, or when a
  source cannot be read. A successful retry from the weekly CronJob clears a previous drill failure. A DBOS delivery
  workflow sends one alert per set of problems per UTC day. The monitor runs where the row namespace holds
  `navigator-postgres-archive` and the deployment has its Slack bot. Web never reads the backup bucket: the
  `navigator-postgres-backup-monitor` Role lets it list pods and Jobs in the namespace.
- **Retention** is the bucket's lifecycle rule. Keep at least two base backups and all WAL newer than the oldest. Setup
  deletes objects at 30 days, which keeps every daily base backup younger than that and the WAL after the oldest.

| Objective | Target | Measured by |
| --- | --- | --- |
| Recovery point (RPO) | 2 minutes of committed data | Drill's `recovered_through` against the live last write |
| Recovery time (RTO) | 1 hour to a verified, promoted copy | Job start/completion timestamps |

These physical backups are the recovery path for the server, its AGE graph, and DBOS. The Iceberg archive is a logical
and analytical copy: it keeps no WAL, has no shared recovery point across the two databases, and does not certify DBOS
replay ([Iceberg archive](iceberg-archive.md#recovery-physical-backups-first)).

### Restore drill

The drill restores into scratch storage in the same namespace. It never connects to the live server, and it reads the
bucket as `navigator-postgres-restore-reader`, which cannot write. Each environment's PostgreSQL overlay applies
`navigator-postgres-restore-drill-weekly`, a CronJob that runs the drill Job's exact spec every Sunday at 13:00 UTC
against the newest completed base backup and the archive's newest WAL. `k8s/postgres/restore-drill-weekly` copies that
spec from the Job, so the two cannot drift.

Every run ends in a stable operations signal on stderr: `postgres_restore_drill_passed: base_backup=<stamp> ...` after
verification, or `postgres_restore_drill_failed: fetch|restore exited <status>`. A missing WAL segment between the base
backup and the archive's newest fails the drill; `scripts/tests/check-postgres-restore-wal-gap.sh` proves it in the
drill's own image. Run the drill on demand in staging first, and in production before calling PostgreSQL recoverable
there:

```bash
kubectl kustomize examples/deploy/k8s/gke/postgres/restore-drill/<env> | place \
  | kubectl --context <context> -n "$NS" apply -f -
kubectl --context <context> -n "$NS" wait --for=condition=complete \
  job/navigator-postgres-restore-drill --timeout=4h
kubectl --context <context> -n "$NS" logs job/navigator-postgres-restore-drill -c restore
```

The log reports the recovery point, databases, extensions, row counts per table, AGE graph vertex and edge counts, and
`recovery_seconds`. Where the database hosts the DBOS executor, it also reports `dbos.workflow_status` counts by status
and release, and the executor identity and release that own each `PENDING` run: a restored pending run resumes only on
an executor with that identity and release ([DBOS durability](dbos-durability.md#several-replicas)). It verifies
Navigator and, when present, Forgejo separately. The Cloud SDK fetch container runs as its named UID 1000; PostgreSQL
runs as UID 999, with the shared scratch volume group 999. The application inventory includes `navigator` and the
provisioner's `navigator_native_<operation>` databases. A native database must retain its exact creation name, OID and
database comment, matching schema and authority contracts, and a completed, connected upgrade chain. These checks do not
start an executor or authorize provider effects. A logical row restore cannot establish native origin.

The mounted `native-origin-contract.json` is generated from the same release's admission builders, rather than from
restored rows. Generate and check it with the release's Hudson before rendering the drill:

```bash
hudson ops postgres native-origin-contract --out k8s/postgres/restore-drill/native-origin-contract.json
hudson ops postgres native-origin-contract --out k8s/postgres/restore-drill/native-origin-contract.json --check
```

Compare the report with the same verifier run against each authorized source database using that exact artifact. Supply
the normal authorized connection options separately; the verifier itself opens no connection:

```bash
psql --no-psqlrc --set=ON_ERROR_STOP=1 \
  --set=native_origin_contract="$(cat k8s/postgres/restore-drill/native-origin-contract.json)" \
  --file=k8s/postgres/restore-drill/verify.sql
```

Record the result. Delete the Job afterwards; its scratch claim goes with it. Successful integrity verification is not
evidence that retained DBOS work or external effects may be replayed; verify that recovery boundary separately.

For a database restored to serve Navigator, keep application traffic fenced off through the restore and start a fresh
Navigator host against it. Startup runs the existing `AssistantChatPurge` DBOS workflow with a fresh run ID and the
current cutoff before application readiness. This clears chats and turns that expired after the backup was taken. A
purge failure prevents the host from serving. Open ingress only after the fresh host reports readiness.

The drill recovers to the end of the archive, which is the right default. A fixed `RECOVERY_TARGET_TIME` needs a commit
after it in the archived WAL: on an idle database, a target later than the last commit fails with `recovery ended before
configured recovery target was reached`. To recover to an earlier point, or from a specific base backup instead of the
newest, replace the Job's value in the rendered stream; drop either `-e` to keep its default:

```bash
kubectl kustomize examples/deploy/k8s/gke/postgres/restore-drill/<env> | place \
  | sed -e '/name: RECOVERY_TARGET_TIME$/{n;s/value: .*/value: "<time>"/;}' \
        -e '/name: RESTORE_BASE_BACKUP$/{n;s/value: .*/value: "<base stamp>"/;}' \
  | kubectl --context <context> -n "$NS" apply -f -
```

`kubectl set env --local` cannot make this change: it rejects the drill's ConfigMap in the stream and drops it, so a
namespace without that ConfigMap gets a Job with no scripts.

Measure recovery time from the Job's start to successful completion so it includes fetching and verification.
`recovery_seconds` measures extraction, WAL replay, and promotion within the restore container. Compare
`recovered_through` with the latest known committed write; an idle database's transaction timestamp can be older than
its newest archived WAL object.

### PostgreSQL image updates

The [image publication workflow](../images/postgres/README.md#weekly-publication) builds, tests, signs, and publishes
the image. Its draft digest-pin PR updates every consumer together. Keep it in draft until a PostgreSQL rollout window
so the application release train keeps using the installed digest. Merging the pin runs [PostgreSQL image
rollout](../.github/workflows/postgres-image-rollout.yml) in `staging-deploy`. The workflow collects the PVC UID, server
and extension versions, and SQL and AGE aggregate counts before and after. The privileged roles Job converges AGE,
pgvector, and PostGIS to the image's defaults, with extension ownership kept away from the application login. The
workflow verifies the installed versions, exercises the application role, makes a fresh physical backup, and restores
that backup into scratch storage.

Review the before-and-after evidence and the restore report in the deployment's private ship log sink under
`ship/postgres-rollout/`, or `ship/<prefix>/postgres-rollout/` when the sink includes a prefix.

The workflow shares deployment concurrency with regular releases. Each protected GitHub Environment uses the existing
ship identity and needs `POSTGRES_ROLLOUT_CLUSTER`, `POSTGRES_ROLLOUT_LOCATION`, and `POSTGRES_ROLLOUT_NAMESPACE` set to
its own coordinates. The staging identity needs permission to run the backup and scratch restore Jobs and upload
evidence to the configured log sink. A release can reconcile the installed PostgreSQL image and initialize a fresh
StatefulSet. A digest change on a retained installation goes through the database rollout.

Production promotion requires separate authorization for the exact digest. After merging the pin, dispatch the rollout
with the digest approved for production. The workflow checks it against the pin on `main` before staging starts.
Production runs after staging completes its backup, scratch restore, and private evidence upload for that digest.

```bash
gh workflow run postgres-image-rollout.yml --ref main -f promote=true -f digest="$APPROVED_DIGEST"
```

The rollout retries transient requests, resumes active Jobs from the same workflow run, and stops if a Job fails.

Rerun a failed production job in the same GitHub run to keep the staging result while `main` carries the approved
digest. Both jobs check the current pin before applying it. The StatefulSet keeps its retained PVC throughout.
PostgreSQL major differences fail the weekly rollout before the StatefulSet changes.

### PostgreSQL major upgrades

A major upgrade moves the recipe's `PG_MAJOR`, the image pin, and the `navigator-postgres-archive` name together. The
weekly rollout refuses a major change. Each deployment instead runs
[`scripts/postgres-major-upgrade.sh`](../scripts/postgres-major-upgrade.sh) in a declared window, staging first, with
kubectl on that deployment's cluster:

```bash
scripts/postgres-major-upgrade.sh <namespace> <run id>
```

The script fences `navigator-web`, Forgejo, and the Forgejo runner controller and records their replica counts in a
`navigator-postgres-fence-<run id>` ConfigMap. It suspends the base-backup schedule and takes a final base backup into
the old major's archive. Then it stops the server, waits for the WAL uploader to ship the last segment, and clears the
spool. [The upgrade Job](../k8s/postgres/major-upgrade/major-upgrade-job.yaml) gathers both majors' binaries beside each
other and runs [`upgrade.sh`](../k8s/postgres/major-upgrade/upgrade.sh) on the retained claim. That script copies
`pgdata`, prepares each Apache AGE database with
[`age-prepare-major.sql`](../k8s/postgres/major-upgrade/age-prepare-major.sql), and initializes the new cluster with the
source's locale, encoding, and checksum setting. It checks every extension's update path, runs `pg_upgrade --check` and
`pg_upgrade --copy`, and renames the untouched source to `pgdata<old major>`. The driver starts the pinned image, runs
[`finish.sql`](../k8s/postgres/major-upgrade/finish.sql) in each database to update the extensions and remap AGE's graph
namespaces. It applies the checked-in backup manifests, so WAL archiving and the base-backup schedule resume in the new
major's archive, then reopens writers.

Before writers reopen, rollback is the printed source image with `pgdata<old major>` renamed back to `pgdata`. After
writers reopen, recover from the new major's backup and WAL. The image workflow runs the same `upgrade.sh` against a
synthetic database through [`major-upgrade.sh`](../images/postgres/tests/major-upgrade.sh) on every pull request.

See the [PostgreSQL upgrade restrictions](https://www.postgresql.org/docs/18/pgupgrade.html) and the [Apache AGE
conversion functions](https://github.com/apache/age/blob/master/age--1.7.0--1.8.0.sql).

## Rollout runbook

Staging first. Production starts only after staging passes every step and its restore drill succeeds. Each step names
its environment's context, namespace, and deployment row.

1. **Secrets.** Add the four client keys to the environment's encrypted `postgres-secrets.enc.yaml`: the server CA
   certificate and three new random passwords. Dry-run, then apply: `hudson ops secrets apply --deployment <name>
   --service postgres [--dry-run]`. The self-signed server certificate doubles as the CA bundle, and both clients must
   accept it: issue it from a config whose `x509_extensions` section holds only the four `navigator-postgres` SANs.
   OpenSSL 3's `req -x509` default adds `CA:TRUE`, which rustls (`navigator-migrate`) refuses as `certificate unknown`;
   a `keyUsage` without `keyCertSign` makes libpq (`psql`) refuse it. Copy the same certificate into the row's
   `NAVIGATOR_FORGEJO_POSTGRES_CA_CERT`.
2. **Backup target.** `hudson ops gcp setup` creates `<project>-postgres-backups` with its 30-day lifecycle rule and
   grants the backup and restore-drill accounts on it ([backups](#backups-and-point-in-time-recovery)). It also
   server-side applies the `navigator-postgres-backup-target` ConfigMap, whose `bucket` key names that bucket, into the
   row namespace for the backup workloads.

3. **Server and backups.** Render with `kubectl kustomize examples/deploy/k8s/gke/postgres/<env> | place`, review,
   pipe the same render to `kubectl --context <context> -n "$NS" apply --dry-run=server -f -`, then apply. The server
   restarts once for the replication settings. Wait for `statefulset/navigator-postgres`. A first apply creates the 100
   GiB claim. Prove pod replacement keeps the same PVC UID, as staging did, before continuing.
4. **Backups verified.** Wait for `navigator-postgres-wal-archive-0` to be ready and `wal/` to fill. Trigger a first
   base backup, then run the restore drill above. Production `web` does not opt in until its own drill passes.

   ```bash
   kubectl --context <context> -n "$NS" create job navigator-postgres-base-backup-initial \
     --from=cronjob/navigator-postgres-base-backup
   ```

5. **Roles and migrate.** The release workflow applies `postgres/access/<env>` after server readiness to converge client
   roles, then pins the migration Job to the same digest as the application image. It waits for migration completion
   before Forgejo or Navigator workloads are updated. To run these steps manually, apply the dedicated role overlay,
   then pin and apply the migration Job as follows:

   ```bash
   kubectl --context <context> -n "$NS" delete job navigator-postgres-roles navigator-migrate --ignore-not-found
   kubectl kustomize examples/deploy/k8s/gke/postgres/access/<env> | place \
     | kubectl --context <context> -n "$NS" apply -f -
   kubectl --context <context> -n "$NS" wait --for=condition=complete job/navigator-postgres-roles --timeout=15m
   kubectl kustomize examples/deploy/k8s/gke/postgres/migrate/<env> | place \
     | kubectl set image --local -f - migrate=<registry>/<web-image>@<release-digest> -o yaml \
     | kubectl --context <context> -n "$NS" apply -f -
   kubectl --context <context> -n "$NS" wait --for=condition=complete job/navigator-migrate --timeout=15m
   ```

   A Job's pod template is immutable, so the first line removes the completed Jobs a release leaves behind, as `ops
   ship` does.
6. **Enroll, then ship.** Under the documented writer freeze, complete global and every required scoped enrollment
   using the verified capture and receipt. Resolve Journal timestamp or history triage through explicit operator
   commands; ordinary boot does not import legacy rows. Then run `hudson ops ship --deployment <name> --tag <release>`.
   Its PostgreSQL-only readiness Job blocks application rollout until the current binary's exact history is complete.
7. **Verify.** Check readiness, then read the Journal through the deployment's authenticated API:

   ```bash
   kubectl --context <context> -n "$NS" get job navigator-postgres-application-readiness
   hudson journal --firm <firm-id> --host <deployment-host> list
   ```

There is no back-out to a `web` without PostgreSQL: PostgreSQL holds the catalogs and matter records, and the journal
routes need it ([`firm-journal.md`](firm-journal.md)).

## Multiple service databases on the shared instance

The PostgreSQL pod is the shared server boundary for Navigator and opt-in Forgejo. Navigator uses `navigator`; Forgejo
uses its separately provisioned `forgejo` database and dedicated non-superuser login, which the
`navigator-forgejo-database` Job converges, as described in [`forgejo-deployment.md`](forgejo-deployment.md). The local
KIND tier runs the same arrangement, proven by `hudson dev forgejo smoke`; see [Forgejo on KIND](forgejo-kind.md). Never
grant either application's role access to the other database. Both databases share the same pod, PVC, resource limits,
maintenance window, instance failure domain, and physical backups: a restore recovers both to the same point. Forgejo's
Git, LFS, and attachment files remain on its own retained volume and must be backed up with its database.

A paired [Iceberg archive](iceberg-archive.md) records each database's identity, inventory, and cutoff. Each database
has its own snapshot and namespace. Verify rehydration in isolated targets.

## Evidence

Focused CI checks a new pod UID, unchanged PVC UID, and retained SQL and AGE data after replacement. It also scales to
zero, deletes/recreates the StatefulSet, verifies retention, accepts TLS, and rejects unencrypted access. KIND proves
claim lifecycle; GKE CSI provisioning and cross-zone recovery require separate environment drills. Manifest tests in
`cli/tests/staging_manifests.rs` hold the roles, migration, backup, and drill contracts, and the staging/production
equivalence; `deploy/src/devx/ship.rs` tests hold mandatory PostgreSQL readiness before rollout.

See [GKE disks](https://docs.cloud.google.com/kubernetes-engine/docs/how-to/persistent-volumes/regional-pd),
[StatefulSet retention contract](https://kubernetes.io/docs/concepts/workloads/controllers/statefulset/), and
[continuous archiving and PITR](https://www.postgresql.org/docs/16/continuous-archiving.html).
