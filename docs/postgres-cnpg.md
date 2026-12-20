# PostgreSQL on CloudNativePG

`hudson ops postgres-cnpg` moves a deployment's PostgreSQL from the `navigator-postgres` StatefulSet onto the
CloudNativePG Cluster `navigator-pg` while preserving acknowledged writes. The Cluster serves the StatefulSet's
certificate and takes over the `navigator-postgres` Service so clients keep their host name, CA bundle, and passwords.

| Step | Changes | Writes refused |
| --- | --- | --- |
| `operators` | cert-manager, CloudNativePG, and the Barman Cloud plugin, cluster-wide | None |
| `replica` | `navigator-pg` streams from the StatefulSet and backs up on its own | None |
| `switchover` | Fence, restart, replay, promote, move the Service, stop the old pod | From fence to Service move |
| `abort` | Lifts the fence after a switchover that stopped before its promotion | None |

Each step takes `--deployment`, refuses when its preconditions fail, and prints its plan without changing anything under
`--dry-run`.

## Client admission and WAL replay

1. **Fence.** The command saves the source's exact `pg_hba.conf` in its ConfigMap and sets connection rules that admit
   only the local PostgreSQL operator and SSL physical replication. It checks the mounted file and observes the server
   reject an SSL SQL connection before draining existing clients. A clean fast restart flushes WAL and closes startup
   processes that inherited the original admission rules.
2. **Fenced position.** The command verifies the new source process applies the fence and the replica is streaming
   again. It reads `pg_current_wal_insert_lsn()` as the position the replica must replay.
3. **Replay.** The command promotes `navigator-pg` only after `pg_last_wal_replay_lsn()` reaches that position. When the
   replay timeout expires, the command stops with the StatefulSet fenced and the Service unchanged.
4. **Move.** After the promotion the Service selects the `navigator-pg` primary on port 5432. The source stays fenced
   and the command scales the StatefulSet to zero. Its volume is retained.

`ops ship` and PostgreSQL cutover commands reserve the same namespace operation record before reconciling PostgreSQL.

A release also refuses a source with an unfinished fence, including when a cutover stops and releases its reservation.

## Before the switchover

Run these once per deployment, in order:

1. `hudson ops gcp setup` grants the `navigator-pg` Kubernetes service account the backup bucket's create and read
   roles and `roles/storage.legacyBucketReader`, because Barman checks the destination by reading the bucket's own
   metadata. It also grants a replace role conditioned to `cnpg/…/backup.info`, because Barman writes a base backup's
   `backup.info` when the backup starts and again when it ends. Nothing it holds deletes, so the `ObjectStore` has no
   `retentionPolicy`; the bucket's lifecycle rule expires old backups.
2. `hudson ops secrets apply --service postgres` writes `navigator-pg-superuser`, the existing superuser login in the
   basic-auth shape CloudNativePG reads.
3. `hudson ops postgres-cnpg operators --deployment <row>` installs the pinned operators from `k8s/cnpg/operators`. It
   needs cluster-admin. It refuses a cluster that already runs another cert-manager build, which it would replace.
   cert-manager takes its leader-election leases in its own namespace, because GKE Autopilot refuses them in
   `kube-system`.
4. `hudson ops postgres-cnpg replica --deployment <row>` applies `k8s/cnpg/cluster`, waits until `navigator-pg` is
   Ready, and confirms it is streaming from the StatefulSet.
   - Backups go to `gs://<backup bucket>/cnpg`, read from the `navigator-postgres-backup-target` ConfigMap.
   - The replica archives WAL and takes the daily base backup before it takes any write.
5. Before the switchover, confirm that a base backup completed: `kubectl get backups` shows `navigator-pg-daily-…` as
   `completed`.
   - A base backup taken on the replica is marked complete only after the StatefulSet closes the current WAL segment.
   - On a quiet server, `SELECT pg_switch_wal()` on `navigator-postgres-0` closes the segment.

## The switchover

```bash
hudson ops postgres-cnpg switchover --deployment <row> --dry-run
hudson ops postgres-cnpg switchover --deployment <row>
```

The dry run reads the same preconditions:

- the Service still selects the StatefulSet,
- `navigator-pg` is a Ready replica with `ContinuousArchiving`,
- the StatefulSet reports it as `streaming`.

Before promotion, `hudson ops postgres-cnpg abort --deployment <row>` restores the original source admission file only
if the recorded replica still runs in recovery. Retry `abort` if it stops while the restored file is propagating.

After promotion, rerun `switchover` to finish moving the Service or retiring the old pod. The operation record named
`navigator-postgres-operation` can outlive a process killed during a cutover or release. Confirm that all release and
cutover commands have stopped before deleting only that record in the affected namespace. Then resume the cutover or
abort it before promotion.

## After the switchover

- `hudson ops ship` sees that the Service selects `navigator-pg` and skips the StatefulSet stage. Roles, migrations,
  and application readiness run against the Service as before.
- The switchover stops the StatefulSet's backup workloads after the promotion and before the Service moves: it scales
  `navigator-postgres-wal-archive` to zero and suspends the `navigator-postgres-base-backup` CronJob. Otherwise the WAL
  receiver would follow the Service and create an unmanaged replication slot on `navigator-pg`. CloudNativePG archives
  WAL and takes the daily base backup from then on; the StatefulSet's earlier backups stay in the bucket.

## KIND rehearsal

`k8s/overlays/kind-cnpg-spike/spike.sh replica` and `switchover` exercise the Rust fence, abort, and switchover on a
disposable worktree KIND tier.

The writer requests a read/write transaction on each new connection. In the hard-fence rehearsal it received 1,657
commit acknowledgments and 574 refusals. After promotion, the fixture found every acknowledged row and matched the
source row counts for 256 existing application tables. The rehearsal also verifies that concurrent ship reconciliation
is refused and abort restores the exact original admission file before writes resume.
