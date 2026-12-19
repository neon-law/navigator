#!/bin/sh
# Drive the CloudNativePG spike (ENG-1564) on a worktree's KIND tier, one step
# at a time, after `cargo run -p hudson -- dev up --path "$PWD"`:
#
#   spike.sh operators   cert-manager, CNPG, and the Barman Cloud plugin
#   spike.sh secrets     basic-auth role Secrets, superuser, S3 identity + bucket
#   spike.sh cluster     the navigator-pg Cluster, then roles.sql through a Job
#   spike.sh migrate     the navigator-migrate Job, as navigator_owner over verify-full
#   spike.sh verify      the restore-drill verify.sql report from navigator-pg
#   spike.sh pitr        base backup, marker rows, PITR into navigator-pg-restore
#   spike.sh cutover     pg_basebackup the legacy StatefulSet into a Cluster
#   spike.sh replica     navigator-pg as a streaming replica of the StatefulSet,
#                        plus a writer that commits through the Service
#   spike.sh switchover  fence, wait for replay, promote, move the Service,
#                        then prove every acknowledged write survived
#   spike.sh down        delete the spike's Clusters and Secrets
#
# Every kubectl call names the KIND context explicitly and refuses any other:
# a developer machine's default context can be a hosted cluster. No secret
# value is passed on a command line or printed.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../../.." && pwd)
context=${CNPG_SPIKE_CONTEXT:?set CNPG_SPIKE_CONTEXT to the tier context, kind-navigator-<fingerprint>}
case $context in kind-*) ;; *) echo "refusing non-KIND context $context" >&2; exit 2 ;; esac
ns=navigator
k() { kubectl --context "$context" "$@"; }
kn() { k --namespace "$ns" "$@"; }
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT

# Copy one existing login Secret's password into a basic-auth Secret for CNPG.
role_secret() {
  password=$(kn get secret "$1" -o jsonpath='{.data.password}')
  [ -n "$password" ] || { echo "$1 has no password" >&2; exit 1; }
  user=$(printf %s "$3" | base64)
  printf '{"apiVersion":"v1","kind":"Secret","type":"kubernetes.io/basic-auth",
    "metadata":{"name":"%s","namespace":"%s","labels":{"cnpg.io/reload":"true"}},
    "data":{"username":"%s","password":"%s"}}' "$2" "$ns" "$user" "$password" | kn apply -f -
}

wait_cluster() {
  kn wait --for=condition=Ready "cluster/$1" --timeout=15m
}

# psql inside an instance over its local socket, as postgres (peer auth).
pod_psql() {
  pod=$1; shift
  kn exec -i "$pod" -c postgres -- psql --no-psqlrc -v ON_ERROR_STOP=1 -U postgres "$@"
}

verify_report() {
  pod=$1; database=${2:-navigator}
  kn exec -i "$pod" -c postgres -- psql --no-psqlrc -v ON_ERROR_STOP=1 -U postgres -d "$database" \
    --set=native_origin_contract="$(cat "$root/k8s/postgres/restore-drill/native-origin-contract.json")" \
    -f - < "$root/k8s/postgres/restore-drill/verify.sql"
}

# Exact row counts of every table outside the system schemas.
table_counts() {
  pod_psql "$1" -d "$2" -At <<'SQL'
SELECT format('%I.%I %s', n.nspname, c.relname,
  (xpath('/row/c/text()', query_to_xml(format('SELECT count(*) AS c FROM %I.%I', n.nspname, c.relname),
    false, true, '')))[1]::text)
FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
WHERE c.relkind IN ('r', 'p') AND n.nspname NOT IN ('pg_catalog', 'information_schema')
ORDER BY 1;
SQL
}

case ${1:-} in
operators)
  k apply --server-side -k "$here/operators" || true
  k --namespace cert-manager rollout status deployment/cert-manager-webhook --timeout=5m
  k apply --server-side -k "$here/operators"
  k --namespace cnpg-system rollout status deployment/cnpg-controller-manager --timeout=5m
  k --namespace cnpg-system rollout status deployment/barman-cloud --timeout=5m
  ;;
secrets)
  role_secret navigator-postgres-migrator navigator-pg-owner navigator_owner
  role_secret navigator-postgres-app navigator-pg-app navigator_app
  role_secret navigator-postgres-backup navigator-pg-backup navigator_backup
  role_secret navigator-postgres-dbos navigator-pg-dbos navigator_dbos
  role_secret navigator-postgres-archive navigator-pg-archive navigator_archive
  role_secret navigator-postgres-auth navigator-pg-superuser postgres
  # A bucket-scoped SeaweedFS identity, added to the tier's startup config.
  bucket=navigator-postgres-backups
  kn get secret navigator-seaweedfs-s3 -o jsonpath='{.data.s3\.json}' | base64 -d > "$scratch/s3.json"
  if ! jq -e --arg b "$bucket" '.identities[] | select(.name == $b)' "$scratch/s3.json" > /dev/null; then
    access=$(openssl rand -hex 16); secret=$(openssl rand -hex 32)
    jq --arg b "$bucket" --arg a "$access" --arg s "$secret" '.identities += [{name: $b,
      credentials: [{accessKey: $a, secretKey: $s}],
      actions: ["Read:\($b)", "Write:\($b)", "List:\($b)", "Tagging:\($b)"]}]' \
      "$scratch/s3.json" > "$scratch/s3.next.json"
    printf '{"data":{"s3.json":"%s"}}' "$(base64 < "$scratch/s3.next.json" | tr -d '\n')" > "$scratch/patch.json"
    kn patch secret navigator-seaweedfs-s3 --type merge --patch-file "$scratch/patch.json"
    printf '{"apiVersion":"v1","kind":"Secret","metadata":{"name":"navigator-pg-backup-s3","namespace":"%s"},
      "stringData":{"ACCESS_KEY_ID":"%s","ACCESS_SECRET_KEY":"%s"}}' "$ns" "$access" "$secret" | kn apply -f -
    kn rollout restart statefulset/seaweedfs
    kn rollout status statefulset/seaweedfs --timeout=5m
  fi
  printf 's3.bucket.create -name=%s -owner=%s\n' "$bucket" "$bucket" |
    kn exec -i seaweedfs-0 -- weed shell -master=localhost:9333 -filer=localhost:8888 > /dev/null
  ;;
cluster)
  k apply --server-side -k "$here/cluster"
  wait_cluster navigator-pg
  kn wait --for=jsonpath='{.status.applied}'=true database/navigator-pg-navigator --timeout=5m
  kn delete job navigator-postgres-roles-cnpg --ignore-not-found
  k apply -k "$here/roles"
  kn wait --for=condition=complete job/navigator-postgres-roles-cnpg --timeout=10m
  ;;
migrate)
  # In-cluster, as in a deployment: kubectl's port-forward drops the tunnel
  # when the first pool closes, before the Clause seed's second pool connects.
  docker build --quiet -f "$here/migrate/Containerfile" -t navigator-migrate:cnpg-spike "$root" > /dev/null
  kind load docker-image navigator-migrate:cnpg-spike --name "${context#kind-}"
  kn delete job navigator-migrate-cnpg --ignore-not-found
  k apply -k "$here/migrate"
  kn wait --for=condition=complete job/navigator-migrate-cnpg --timeout=15m
  kn logs job/navigator-migrate-cnpg | tail -3
  # The certificate names the Service clients use today.
  kn get secret navigator-pg-server -o jsonpath='{.data.tls\.crt}' | base64 -d |
    openssl x509 -noout -text | grep -A1 "Subject Alternative Name"
  ;;
verify)
  verify_report navigator-pg-1
  ;;
pitr)
  pod_psql navigator-pg-1 -d navigator <<'SQL'
DROP SCHEMA IF EXISTS cnpg_spike CASCADE;
CREATE SCHEMA cnpg_spike;
CREATE TABLE cnpg_spike.marker (label text PRIMARY KEY, at timestamptz DEFAULT now());
INSERT INTO cnpg_spike.marker (label) VALUES ('before-base-backup');
SQL
  kn delete backup navigator-pg-spike --ignore-not-found
  printf '{"apiVersion":"postgresql.cnpg.io/v1","kind":"Backup","metadata":{"name":"navigator-pg-spike","namespace":"%s"},
    "spec":{"cluster":{"name":"navigator-pg"},"method":"plugin",
    "pluginConfiguration":{"name":"barman-cloud.cloudnative-pg.io"}}}' "$ns" | kn apply -f -
  kn wait --for=jsonpath='{.status.phase}'=completed backup/navigator-pg-spike --timeout=15m
  pod_psql navigator-pg-1 -d navigator -c "INSERT INTO cnpg_spike.marker (label) VALUES ('after-base-backup')"
  sleep 2
  target=$(pod_psql navigator-pg-1 -d navigator -At -c "SELECT to_char(now() AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS.US\"Z\"')")
  sleep 2
  pod_psql navigator-pg-1 -d navigator -c "INSERT INTO cnpg_spike.marker (label) VALUES ('after-target')"
  pod_psql navigator-pg-1 -d navigator -c "SELECT pg_switch_wal()" > /dev/null
  sleep 30
  echo "recovery target $target"
  kn delete cluster navigator-pg-restore --ignore-not-found --wait=true
  k kustomize "$here/restore" | sed "s/RECOVERY_TARGET_TIME/$target/" | kn apply -f -
  wait_cluster navigator-pg-restore
  pod_psql navigator-pg-restore-1 -d navigator -c "TABLE cnpg_spike.marker ORDER BY at"
  verify_report navigator-pg-restore-1
  ;;
cutover)
  kn delete cluster navigator-pg-cutover --ignore-not-found --wait=true
  k apply -k "$here/cutover"
  wait_cluster navigator-pg-cutover
  # Compare every application database the legacy server holds, table by
  # table. A tier whose `web` has not run has no DBOS schema, which verify.sql
  # requires, so exact row counts are the comparison that always applies.
  for database in $(pod_psql navigator-postgres-0 -d postgres -At -c \
      "SELECT datname FROM pg_database WHERE NOT datistemplate AND datname <> 'postgres' ORDER BY 1"); do
    table_counts navigator-postgres-0 "$database" > "$scratch/legacy.txt"
    table_counts navigator-pg-cutover-1 "$database" > "$scratch/cutover.txt"
    if diff "$scratch/legacy.txt" "$scratch/cutover.txt" > /dev/null; then
      echo "$database: $(wc -l < "$scratch/legacy.txt" | tr -d ' ') tables, row counts match the legacy server"
    else
      echo "$database: row counts differ"; diff "$scratch/legacy.txt" "$scratch/cutover.txt" | head -20
    fi
  done
  ;;
replica)
  # The writer's table, on the StatefulSet, before the replica clones it.
  pod_psql navigator-postgres-0 -d navigator <<'SQL'
DROP SCHEMA IF EXISTS cnpg_cutover CASCADE;
CREATE SCHEMA cnpg_cutover AUTHORIZATION navigator_owner;
CREATE TABLE cnpg_cutover.writes (id bigint PRIMARY KEY, at timestamptz NOT NULL DEFAULT now());
ALTER TABLE cnpg_cutover.writes OWNER TO navigator_owner;
SQL
  kn delete cluster navigator-pg --ignore-not-found --wait=true
  k apply -k "$here/replica"
  wait_cluster navigator-pg
  pod_psql navigator-postgres-0 -d postgres -c \
    "SELECT application_name, state, sync_state, replay_lag FROM pg_stat_replication"
  kn scale deployment/navigator-pg-cutover-writer --replicas=1
  kn rollout status deployment/navigator-pg-cutover-writer --timeout=5m
  ;;
switchover)
  # 1. Fence the StatefulSet: new transactions are read-only and every open
  #    client session ends. ALTER SYSTEM writes postgresql.auto.conf, which is
  #    not WAL, so the replica does not inherit the fence. The replica's
  #    walsender is not a client backend and keeps streaming.
  pod_psql navigator-postgres-0 -d postgres -At <<'SQL'
ALTER SYSTEM SET default_transaction_read_only = on;
SELECT pg_reload_conf();
SELECT pg_sleep(1);
SELECT count(pg_terminate_backend(pid, 5000)) FROM pg_stat_activity
WHERE backend_type = 'client backend' AND pid <> pg_backend_pid();
SQL
  # 2. The last WAL position any acknowledged commit can occupy.
  fence=$(pod_psql navigator-postgres-0 -d postgres -At -c "SELECT pg_current_wal_lsn()")
  echo "fenced at $fence"
  # 3. Promote only once the replica has replayed through it.
  for _ in $(seq 1 120); do
    replayed=$(pod_psql navigator-pg-1 -d postgres -At -c \
      "SELECT pg_last_wal_replay_lsn() >= '$fence'::pg_lsn")
    [ "$replayed" = t ] && break
    sleep 1
  done
  [ "$replayed" = t ] || { echo "replica has not replayed $fence; the StatefulSet stays fenced" >&2; exit 1; }
  echo "replica replayed through $fence"
  kn patch cluster navigator-pg --type merge -p '{"spec":{"replica":{"enabled":false}}}'
  for _ in $(seq 1 180); do
    primary=$(pod_psql navigator-pg-1 -d postgres -At -c "SELECT NOT pg_is_in_recovery()" 2>/dev/null || true)
    [ "$primary" = t ] && break
    sleep 1
  done
  [ "$primary" = t ] || { echo "navigator-pg was not promoted" >&2; exit 1; }
  # 4. The Service clients already use now selects the CNPG primary.
  kn patch service navigator-postgres --type json -p '[
    {"op":"replace","path":"/spec/selector","value":{"cnpg.io/cluster":"navigator-pg","cnpg.io/instanceRole":"primary"}},
    {"op":"replace","path":"/spec/ports/0/targetPort","value":5432}]'
  echo "navigator-postgres now selects the navigator-pg primary"
  # A client that connected during the fence holds a read-only session on
  # the StatefulSet; end it, then stop the pod. Its volume is retained.
  pod_psql navigator-postgres-0 -d postgres -At -c "SELECT count(pg_terminate_backend(pid, 5000)) FROM pg_stat_activity
    WHERE backend_type = 'client backend' AND pid <> pg_backend_pid()" > /dev/null
  sleep 20
  # 5. Every write the server acknowledged, before or after the switch, is on
  #    the new primary.
  kn logs deployment/navigator-pg-cutover-writer | awk '$1 == "ok" {print $2}' | sort > "$scratch/acked.txt"
  kn logs deployment/navigator-pg-cutover-writer | awk '$1 == "fail"' | wc -l | tr -d ' ' > "$scratch/failed.txt"
  pod_psql navigator-pg-1 -d navigator -At -c "SELECT id FROM cnpg_cutover.writes" | sort > "$scratch/stored.txt"
  missing=$(comm -23 "$scratch/acked.txt" "$scratch/stored.txt" | wc -l | tr -d ' ')
  before=$(pod_psql navigator-postgres-0 -d navigator -At -c "SELECT count(*) FROM cnpg_cutover.writes")
  echo "acknowledged $(wc -l < "$scratch/acked.txt" | tr -d ' '), refused $(cat "$scratch/failed.txt"),"\
    "stored on navigator-pg $(wc -l < "$scratch/stored.txt" | tr -d ' ') ($before before the fence), missing $missing"
  [ "$missing" = 0 ] || { echo "acknowledged writes are missing" >&2; exit 1; }
  # Every other table matches the fenced StatefulSet exactly.
  for database in $(pod_psql navigator-postgres-0 -d postgres -At -c \
      "SELECT datname FROM pg_database WHERE NOT datistemplate AND datname <> 'postgres' ORDER BY 1"); do
    table_counts navigator-postgres-0 "$database" | { grep -v '^cnpg_cutover\.' || true; } > "$scratch/legacy.txt"
    table_counts navigator-pg-1 "$database" | { grep -v '^cnpg_cutover\.' || true; } > "$scratch/new.txt"
    if diff "$scratch/legacy.txt" "$scratch/new.txt" > /dev/null; then
      echo "$database: $(wc -l < "$scratch/legacy.txt" | tr -d ' ') tables, row counts match the fenced StatefulSet"
    else
      echo "$database: row counts differ"; diff "$scratch/legacy.txt" "$scratch/new.txt" | head -20; exit 1
    fi
  done
  # As `hudson ops postgres-cnpg switchover` ends: the StatefulSet's pod
  # stops and its volume stays.
  kn scale statefulset/navigator-postgres --replicas=0
  ;;
down)
  kn delete cluster navigator-pg navigator-pg-restore navigator-pg-cutover --ignore-not-found
  kn delete -k "$here/cluster" --ignore-not-found
  kn delete secret navigator-pg-owner navigator-pg-app navigator-pg-backup navigator-pg-dbos \
    navigator-pg-archive navigator-pg-superuser navigator-pg-backup-s3 --ignore-not-found
  ;;
*)
  sed -n '2,15p' "$0"; exit 2 ;;
esac
