#!/usr/bin/env bash
# Apply the checked-in image pin to an existing, same-major deployment.
# Invocation output contains private rollout evidence. Keep it in the operator log sink.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
namespace=${1:?namespace required}
tier=${2:?staging or production required}
run=${3:?unique run identifier required}
[[ "$namespace" =~ ^[a-z0-9]([a-z0-9-]*[a-z0-9])?$ && "$run" =~ ^[0-9]+-[0-9]+$ ]]
[[ "$tier" == staging || "$tier" == production ]]
ref="ghcr.io/neon-law/navigator/postgres@$(sed -n 's/^    digest: //p' k8s/postgres/kustomization.yaml)"
[[ "$ref" =~ @sha256:[a-f0-9]{64}$ ]]
major=$(sed -n 's/^ARG PG_MAJOR=//p' images/postgres/Containerfile)

scratch=$(mktemp -d)
KUBE_INPUT=
trap 'rm -rf "$scratch"' EXIT

# Every server write below reconciles a named object. Keep the input and
# output for each attempt so an interrupted request can be retried safely.
kube() {
  local attempt status
  for attempt in 1 2 3; do
    status=0
    kubectl --namespace "$namespace" "$@" < "${KUBE_INPUT:-/dev/null}" > "$scratch/out" 2> "$scratch/err" || status=$?
    if [[ "$status" == 0 || "$attempt" == 3 ]] ||
      ! grep -qiE 'TLS handshake timeout|connection reset by peer|i/o timeout' "$scratch/err"; then
      cat "$scratch/out"
      cat "$scratch/err" >&2
      return "$status"
    fi
    sleep 2
  done
}

wait_job() {
  local job=$1 timeout=$2 state
  local deadline=$((SECONDS + timeout))
  while (( SECONDS < deadline )); do
    state=$(kube get job "$job" --request-timeout=20s -o json | jq -r '
      [.status.conditions[]? | select(.status == "True") | .type]
      | if index("Failed") or index("FailureTarget") then "failed"
        elif index("Complete") then "complete"
        else "running" end')
    case "$state" in
      complete) return 0 ;;
      failed)
        echo "Job $job failed" >&2
        kube logs "job/$job" --all-containers=true --tail=100 >&2 || true
        return 1
        ;;
    esac
    sleep 5
  done
  echo "Job $job did not complete in $timeout seconds" >&2
  return 1
}
sql() {
  local database=$1
  shift
  kube exec -i navigator-postgres-0 -c postgres -- sh -ec '
    export PGPASSWORD="$(cat "$POSTGRES_PASSWORD_FILE")"
    exec psql -X -v ON_ERROR_STOP=1 -U postgres -d "$@"
  ' sh "$database" "$@"
}
claim_uid() {
  kube get pvc data-navigator-postgres-0 -o jsonpath='{.metadata.uid}'
}
cat > "$scratch/snapshot.sql" <<'SQL'
BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY;
SELECT 'server', current_setting('server_version_num');
SELECT extname, extversion FROM pg_extension ORDER BY extname;
SELECT format('SELECT %L, count(*) FROM %I.%I', schemaname || '.' || tablename, schemaname, tablename)
FROM pg_tables WHERE schemaname = 'public' AND tablename <> 'spatial_ref_sys'
ORDER BY tablename
\gexec
SELECT EXISTS (SELECT FROM pg_extension WHERE extname = 'age') AS has_age \gset
\if :has_age
SELECT format('SELECT %L, count(*) FROM %s', n.nspname || '.' || c.relname, c.oid::regclass)
FROM ag_catalog.ag_graph g JOIN pg_namespace n ON g.namespace::oid = n.oid
JOIN pg_class c ON c.relnamespace = n.oid AND c.relkind = 'r'
ORDER BY n.nspname, c.relname
\gexec
\endif
COMMIT;
SQL
snapshot() {
  for database in "${databases[@]}"; do
    echo "database=$database"
    KUBE_INPUT="$scratch/snapshot.sql" sql "$database" -At
  done
}

# PostgreSQL 16 and 18 never share a data directory. Refuse a weekly rollout
# across a major, including an attempted rollback across that boundary.
live_major=$(sql postgres -Atc "SELECT current_setting('server_version_num')::int / 10000")
[[ "$live_major" == "$major" ]] || { echo "Run the PostgreSQL major-upgrade procedure first"; exit 1; }
# The recipe's major moves before the pin that publishes it. Read the pinned
# image's own major so a recipe change never rolls an older pin onto newer data.
pinned_major=$(docker buildx imagetools inspect "$ref" --format '{{json .Image}}' | jq -r '
  [.. | objects | select(has("Labels")) | .Labels["org.opencontainers.image.description"]] | first' |
  sed -nE 's/^PostgreSQL ([0-9]+)\..*/\1/p')
[[ "$pinned_major" == "$major" ]] || {
  echo "The pin is PostgreSQL ${pinned_major:-unknown}, not $major; land the published pin first" >&2
  exit 1
}
# A failed workflow attempt can leave a Job running after its caller exits.
# Reuse that attempt's objects when rerunning the same GitHub workflow.
active_run=$(kube get jobs -o json | jq -r '
  .items[]
  | select(.metadata.name | test("^postgres-image-(roles|backup|restore)-[0-9]+-[0-9]+$"))
  | select(([.status.conditions[]? | select(.status == "True") | .type]
    | index("Complete") or index("Failed") or index("FailureTarget")) | not)
  | .metadata.name
  | capture("(?<run>[0-9]+-[0-9]+)$").run' | sort -u)
if [[ -n "$active_run" && "$active_run" != "$run" ]]; then
  if [[ ! "$active_run" =~ ^[0-9]+-[0-9]+$ || "${active_run%-*}" != "${run%-*}" ]]; then
    echo 'Another PostgreSQL image rollout has active Jobs' >&2
    exit 1
  fi
  echo "Resuming PostgreSQL rollout Jobs for $active_run"
  run=$active_run
fi
uid=$(claim_uid)
[[ -n "$uid" ]]
database_list=$(sql postgres -Atc "
  SELECT datname FROM pg_database WHERE NOT datistemplate AND
  (datname IN ('navigator','forgejo') OR datname ~ '^navigator_native_[0-9a-f]{32}$') ORDER BY 1")
databases=()
while IFS= read -r database; do
  databases+=("$database")
done <<< "$database_list"
[[ " ${databases[*]} " == *" navigator "* ]]
echo "before ref=$ref pvc_uid=$uid"
snapshot

kube set image statefulset/navigator-postgres "postgres=$ref"
kube rollout status statefulset/navigator-postgres --timeout=15m
[[ "$uid" == "$(claim_uid)" ]]
# The roles overlay uses the same pin and the retained client's service and CA.
# Keep one privileged Job as the extension-owner boundary.
roles="postgres-image-roles-$run"
kubectl kustomize k8s/postgres/access |
  sed -e "s/^  namespace: navigator$/  namespace: $namespace/" \
    -e "s/name: navigator-postgres-roles$/name: $roles/" > "$scratch/roles.yaml"
kube apply -f "$scratch/roles.yaml"
wait_job "$roles" 900
kube logs "job/$roles"
kube delete configmap "$roles" --ignore-not-found
for database in "${databases[@]}"; do
  [[ "$database" != forgejo ]] || continue
  [[ $(sql "$database" -Atc "SELECT count(*) FROM pg_available_extensions
     WHERE name IN ('age','vector','postgis') AND installed_version = default_version") == 3 ]]
  sql "$database" -Atc "SET ROLE navigator_app; SELECT ST_SRID(ST_SetSRID(ST_MakePoint(0,0),4326)),
    '[1,0,0]'::vector <=> '[1,0,0]'::vector, to_tsvector('english','fixture');"
done
echo "after ref=$ref pvc_uid=$(claim_uid)"
snapshot

kube set image statefulset/navigator-postgres-wal-archive "receive=$ref"
kube rollout status statefulset/navigator-postgres-wal-archive --timeout=15m
kube set image cronjob/navigator-postgres-base-backup "basebackup=$ref"
backup="postgres-image-backup-$run"
kube create job "$backup" --from=cronjob/navigator-postgres-base-backup --dry-run=client -o yaml > "$scratch/backup.yaml"
kube apply -f "$scratch/backup.yaml"
wait_job "$backup" 10800
stamp=$(kube logs "job/$backup" -c upload | sed -n 's/^base backup \([0-9TZ-]*\) uploaded$/\1/p')
[[ "$stamp" =~ ^[0-9]{8}T[0-9]{6}Z$ ]]
if [[ "$tier" == staging ]]; then
  drill="postgres-image-restore-$run"
  kubectl kustomize k8s/postgres/restore-drill |
    sed -e "s/^  namespace: navigator$/  namespace: $namespace/" \
      -e "s/name: navigator-postgres-restore-drill$/name: $drill/" \
      -e "/name: RESTORE_BASE_BACKUP$/{n;s/value: .*/value: \"$stamp\"/;}" > "$scratch/restore.yaml"
  kube apply -f "$scratch/restore.yaml"
  wait_job "$drill" 14400
  kube logs "job/$drill" -c restore
  kube delete "job/$drill" "configmap/$drill" --wait=true --ignore-not-found
fi
[[ "$uid" == "$(claim_uid)" ]]
echo "verified tier=$tier ref=$ref pvc_uid=$uid backup=$stamp"
