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

kube() { kubectl --namespace "$namespace" "$@"; }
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
snapshot() {
  for database in "${databases[@]}"; do
    echo "database=$database"
    sql "$database" -At <<'SQL'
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
  done
}

# PostgreSQL 16 and 18 never share a data directory. Refuse a weekly rollout
# across a major, including an attempted rollback across that boundary.
live_major=$(sql postgres -Atc "SELECT current_setting('server_version_num')::int / 10000")
[[ "$live_major" == "$major" ]] || { echo "Run the PostgreSQL major-upgrade procedure first"; exit 1; }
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
    -e "s/name: navigator-postgres-roles$/name: $roles/" | kube apply -f -
kube wait --for=condition=complete "job/$roles" --timeout=15m
kube logs "job/$roles"
kube delete configmap "$roles"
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
kube create job "$backup" --from=cronjob/navigator-postgres-base-backup
kube wait --for=condition=complete "job/$backup" --timeout=3h
stamp=$(kube logs "job/$backup" -c upload | sed -n 's/^base backup \([0-9TZ-]*\) uploaded$/\1/p')
[[ "$stamp" =~ ^[0-9]{8}T[0-9]{6}Z$ ]]
if [[ "$tier" == staging ]]; then
  drill="postgres-image-restore-$run"
  kubectl kustomize k8s/postgres/restore-drill |
    sed -e "s/^  namespace: navigator$/  namespace: $namespace/" \
      -e "s/name: navigator-postgres-restore-drill$/name: $drill/" \
      -e "/name: RESTORE_BASE_BACKUP$/{n;s/value: .*/value: \"$stamp\"/;}" |
    kube apply -f -
  kube wait --for=condition=complete "job/$drill" --timeout=4h
  kube logs "job/$drill" -c restore
  kube delete "job/$drill" "configmap/$drill" --wait=true
fi
[[ "$uid" == "$(claim_uid)" ]]
echo "verified tier=$tier ref=$ref pvc_uid=$uid backup=$stamp"
