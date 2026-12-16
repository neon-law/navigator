#!/usr/bin/env bash
# Upgrade one deployment's PostgreSQL to the pinned image's major, in place.
#
#   scripts/postgres-major-upgrade.sh <namespace> <run id>
#
# Point kubectl at the deployment's cluster and run inside a declared window:
# writers stay fenced for the whole run. The order is fence, final base backup,
# stop, drain the WAL spool, upgrade (k8s/postgres/major-upgrade), start the
# pinned image, finish extensions, resume backups, first base backup, unfence. The previous
# major's data stays on the claim as `pgdata<old major>` and its last backup
# in its own archive.
# Before writers reopen, rollback is the StatefulSet on the printed source
# image with that directory renamed back to `pgdata`.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
namespace=${1:?namespace required}
run=${2:?run identifier required}
[[ "$namespace" =~ ^[a-z0-9]([a-z0-9-]*[a-z0-9])?$ && "$run" =~ ^[a-z0-9]([a-z0-9-]*[a-z0-9])?$ ]]
k() { kubectl --namespace "$namespace" "$@"; }
# Wait for a Job's first terminal condition (a failed Job never becomes
# complete); on failure print its logs and stop with writers still fenced.
wait_job() {
  local job=$1 deadline=$((SECONDS + $2)) state
  until state=$(k get "job/$job" -o jsonpath='{.status.conditions[?(@.status=="True")].type}') \
      && [[ "$state" =~ Complete|Failed ]]; do
    (( SECONDS < deadline )) || { state=Timeout; break; }
    sleep 10
  done
  [[ "$state" =~ Complete ]] && return 0
  k logs "job/$job" --all-containers --tail=200 >&2 || true
  echo "job/$job ${state:-failed}; writers stay fenced" >&2
  exit 1
}
psql_live() { k exec -i navigator-postgres-0 -c postgres -- psql -X -U postgres -v ON_ERROR_STOP=1 "$@"; }

target="ghcr.io/neon-law/navigator/postgres@$(sed -n 's/^    digest: //p' k8s/postgres/kustomization.yaml)"
major=$(sed -n 's/^ARG PG_MAJOR=//p' images/postgres/Containerfile)
[[ "$target" =~ @sha256:[a-f0-9]{64}$ && "$major" =~ ^[0-9]+$ ]]
source=$(k get statefulset navigator-postgres \
  -o jsonpath='{.spec.template.spec.containers[?(@.name=="postgres")].image}')
live=$(psql_live -d postgres -Atc "SELECT current_setting('server_version_num')::int / 10000")
if [[ "$live" == "$major" ]]; then
  echo "navigator-postgres already runs PostgreSQL $major"
  exit 0
fi
(( live < major )) || { echo "live PostgreSQL $live is newer than the pinned $major" >&2; exit 1; }
echo "==> upgrading $namespace from PostgreSQL $live ($source) to $major ($target)"

scaled_to_zero() {
  local deadline=$((SECONDS + 600))
  until [[ "$(k get "$1" -o jsonpath='{.status.replicas}')" =~ ^0?$ ]]; do
    (( SECONDS < deadline )) || { echo "$1 did not stop" >&2; exit 1; }
    sleep 5
  done
}

# 1. Fence every writer and record what to restore.
fence=()
for writer in deployment/navigator-web deployment/navigator-forgejo-runner-controller statefulset/navigator-forgejo; do
  replicas=$(k get "$writer" -o jsonpath='{.spec.replicas}' 2>/dev/null) || continue
  fence+=("$writer=$replicas")
done
k create configmap "navigator-postgres-fence-$run" --from-literal=writers="${fence[*]}"
echo "==> fencing ${fence[*]} (recorded in configmap/navigator-postgres-fence-$run)"
k patch cronjob navigator-postgres-base-backup -p '{"spec":{"suspend":true}}'
for entry in "${fence[@]}"; do k scale "${entry%=*}" --replicas=0; done
for entry in "${fence[@]}"; do scaled_to_zero "${entry%=*}"; done

# 2. A final base backup of the fenced source, in its own major's archive.
k create job "navigator-postgres-final-backup-$run" --from=cronjob/navigator-postgres-base-backup
wait_job "navigator-postgres-final-backup-$run" 1800

# 3. Stop the server, let the WAL uploader ship the last segment, then clear
#    the spool so the next major's receiver starts empty.
k scale statefulset/navigator-postgres --replicas=0
scaled_to_zero statefulset/navigator-postgres
if [[ -n "$(k get pod navigator-postgres-wal-archive-0 -o name 2>/dev/null)" ]]; then
  stopped=$(date -u +%s)
  until (( $(k exec navigator-postgres-wal-archive-0 -c upload -- cat /wal/last-upload) > stopped + 5 )); do sleep 10; done
  k exec navigator-postgres-wal-archive-0 -c upload -- sh -c 'rm -f /wal/spool/*'
fi
k scale statefulset/navigator-postgres-wal-archive --replicas=0
scaled_to_zero statefulset/navigator-postgres-wal-archive

# 4. Upgrade on the claim.
k delete job navigator-postgres-major-upgrade --ignore-not-found --wait
kubectl kustomize k8s/postgres/major-upgrade \
  | sed -e "s#image: navigator/postgres-source:live-server\$#image: $source#" -e "s#namespace: navigator\$#namespace: $namespace#" \
  | k apply -f -
# The source cluster stays untouched on any failure here.
wait_job navigator-postgres-major-upgrade 3600
k logs job/navigator-postgres-major-upgrade -c upgrade --tail=5

# 5. Start the pinned image and finish each database's extensions.
k set image statefulset/navigator-postgres postgres="$target"
k scale statefulset/navigator-postgres --replicas=1
k rollout status statefulset/navigator-postgres --timeout=10m
[[ "$(psql_live -d postgres -Atc "SELECT current_setting('server_version_num')::int / 10000")" == "$major" ]]
for db in $(psql_live -d postgres -Atc "SELECT datname FROM pg_database WHERE datallowconn AND NOT datistemplate"); do
  psql_live -d "$db" < k8s/postgres/major-upgrade/finish.sql
done

# 6. Resume backups into the new major's archive with the checked-in backup
#    manifests (the next release applies the same objects). Writers reopen only
#    after the new archive holds a base backup, so every WAL segment they write
#    has one to replay from.
kubectl kustomize k8s/postgres/backup \
  | sed -e "s#namespace: navigator\$#namespace: $namespace#" \
  | k apply -f -
k rollout status statefulset/navigator-postgres-wal-archive --timeout=10m
k delete job "navigator-postgres-first-backup-$run" --ignore-not-found
k create job "navigator-postgres-first-backup-$run" --from=cronjob/navigator-postgres-base-backup
wait_job "navigator-postgres-first-backup-$run" 3600
k logs "job/navigator-postgres-first-backup-$run" -c upload --tail=1
for entry in "${fence[@]}"; do k scale "${entry%=*}" --replicas="${entry#*=}"; done
k delete configmap "navigator-postgres-fence-$run"
echo "==> PostgreSQL $major is live in $namespace; source image was $source"
