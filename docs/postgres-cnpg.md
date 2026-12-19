# PostgreSQL on CloudNativePG

`hudson ops postgres-cnpg` moves a deployment's PostgreSQL from the `navigator-postgres` StatefulSet onto the
CloudNativePG Cluster `navigator-pg` without losing an acknowledged write. Clients keep their host name, CA bundle, and
passwords: the Cluster serves the StatefulSet's certificate, and the `navigator-postgres` Service moves onto it.

| Step | Changes | Writes refused |
| --- | --- | --- |
| `operators` | cert-manager, CloudNativePG, and the Barman Cloud plugin, cluster-wide | None |
| `replica` | `navigator-pg` streams from the StatefulSet and backs up on its own | None |
| `switchover` | Fence, wait for replay, promote, move the Service, stop the StatefulSet's pod | About 15 seconds |
| `abort` | Lifts the fence after a switchover that stopped before its promotion | None |

Each step takes `--deployment`, refuses when its preconditions fail, and prints its plan without changing anything under
`--dry-run`.

## Why no acknowledged write is lost

1. **Fence.** The StatefulSet sets `default_transaction_read_only`, then ends every client session and waits for each to
   exit. From then on a write fails; it is never acknowledged and then dropped.
2. **Fenced position.** The command reads `pg_current_wal_lsn()` after the last session ends. Every commit the
   StatefulSet acknowledged sits at or before that position.
3. **Replay.** The command promotes `navigator-pg` only after `pg_last_wal_replay_lsn()` reaches that position. If
   replay does not get there within `--replay-timeout-minutes` (default 10), the command stops. The StatefulSet stays
   fenced and the Service unchanged.
4. **Move.** After the promotion the Service selects the `navigator-pg` primary on port 5432. The command ends any
   session that reached the StatefulSet during the fence and scales the StatefulSet to zero. Its volume is retained.

The fence is `ALTER SYSTEM`, which writes `postgresql.auto.conf` and not WAL, so the promoted Cluster does not inherit
it.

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

During the switchover, writes are refused from the fence until the Service moves. A request that writes in that window
fails; nothing it wrote is acknowledged.

If the switchover stops before the promotion, `hudson ops postgres-cnpg abort --deployment <row>` lifts the fence. The
replica keeps streaming, and the switchover can run again.

After the promotion there is no command back. Writes after the switchover exist only in `navigator-pg` and its backups.
The StatefulSet's retained volume holds the data as of the fence.

## After the switchover

- `hudson ops ship` sees that the Service selects `navigator-pg` and skips the StatefulSet stage. Roles, migrations,
  and application readiness run against the Service as before.
- The switchover stops the StatefulSet's backup workloads after the promotion and before the Service moves: it scales
  `navigator-postgres-wal-archive` to zero and suspends the `navigator-postgres-base-backup` CronJob. Otherwise the WAL
  receiver would follow the Service and create an unmanaged replication slot on `navigator-pg`. CloudNativePG archives
  WAL and takes the daily base backup from then on; the StatefulSet's earlier backups stay in the bucket.

## Not yet shown on GKE

The staging rehearsal has run every step before the switchover (see Evidence). The switchover itself has run only on
KIND, which does not run the StatefulSet's backup workloads.

## Evidence

`k8s/overlays/kind-cnpg-spike/spike.sh replica` and `switchover` rehearse the same SQL and patches on a worktree's KIND
tier. A writer commits through the Service every 100 ms for the whole run.

Two runs on 2026-12-19 refused writes for 13.8 and 6.5 seconds and lost none:

| Run | Operators | Fenced at | Acknowledged | Missing | Writes refused |
| --- | --- | --- | --- | --- | --- |
| 1 | Release manifests | `0/60087E8` | 324 | 0 | 13.8 s |
| 2 | `k8s/cnpg/operators`, fresh tier | `0/6002598` | 2,818 | 0 | 6.5 s |

In both runs every other table's row count matched the fenced StatefulSet. On run 2:

- The replica completed a base backup before its promotion.
- The writer's existing passwords still worked a minute after the promotion.
- The promoted Cluster reported `LastBackupSucceeded` and `ContinuousArchivingSuccess`.

On staging, on 2026-12-19, every step before the switchover ran:

- Autopilot admitted the operators and `navigator-pg`, and its volume bound on `navigator-postgres-retain`.
- `navigator-pg` streamed from the StatefulSet.
- Through Workload Identity, it archived WAL and completed a base backup to `gs://<backup bucket>/cnpg`, whose
  `backup.info` reached `status=DONE`.
- Two gaps surfaced and are now fixed in `ops gcp setup` and `k8s/cnpg/operators`:
   - archiving failed with a 403 until the bucket-metadata role was granted;
   - cert-manager's webhook was untrusted until its leases moved out of `kube-system`.
