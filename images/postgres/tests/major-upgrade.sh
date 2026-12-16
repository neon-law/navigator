#!/usr/bin/env bash
# Rehearse PostgreSQL 16 -> 18 in copy mode using disposable synthetic data.
set -euo pipefail
cd "$(dirname "$0")"
source=${1:?PostgreSQL 16 source image}
target=${2:?PostgreSQL 18 target image}
name="navigator-major-upgrade-${RANDOM}-$$"
volume="$name-data"
old="$name-old"
new="$name-new"
cleanup() {
  docker rm -f "$old" "$new" >/dev/null 2>&1 || true
  docker volume rm "$volume" >/dev/null 2>&1 || true
  docker image rm "$name" >/dev/null 2>&1 || true
}
trap cleanup EXIT
docker build --build-arg "SOURCE=$source" --build-arg "TARGET=$target" \
  -t "$name" -f major-upgrade.Containerfile .
docker run --rm --entrypoint sh -v "$volume:/upgrade" "$name" -ec 'chown postgres:postgres /upgrade'
start() {
  docker run -d --name "$1" -e POSTGRES_PASSWORD=synthetic -e POSTGRES_DB=navigator \
    -e "PGDATA=/upgrade/$2" -v "$volume:/upgrade" "$3" >/dev/null
  for _ in $(seq 1 60); do
    if docker exec "$1" pg_isready -h 127.0.0.1 -U postgres -d navigator >/dev/null 2>&1; then return; fi
    sleep 1
  done
  docker logs "$1"
  return 1
}
sql() { docker exec -i "$1" psql -X -v ON_ERROR_STOP=1 -U postgres -d navigator "${@:2}"; }
roles() {
  docker exec "$1" sh -ec '
    for role in app migrator backup; do
      mkdir -p /etc/navigator/postgres/"$role"
      printf synthetic > /etc/navigator/postgres/"$role"/password
    done'
  sql "$1" < ../../../k8s/postgres/access/roles.sql
}
start "$old" source "$source"
roles "$old"
sql "$old" < extension-upgrade-seed.sql
sql "$old" -c "COMMENT ON DATABASE navigator IS 'synthetic major upgrade fixture'"
identity="SELECT oid, shobj_description(oid, 'pg_database') FROM pg_database WHERE datname = current_database()"
extensions="SELECT extname, extversion FROM pg_extension WHERE extname IN ('age','vector','postgis') ORDER BY extname"
before=$(sql "$old" -Atc "$identity")
sql "$old" -Atc "$extensions"
docker stop "$old" >/dev/null

# The cluster Job runs this same script; the bridge image carries both majors.
docker run --rm --user postgres --entrypoint bash -e CHECKS=/checks \
    -v "$PWD/../../../k8s/postgres/major-upgrade:/checks:ro" \
    -v "$volume:/upgrade" "$name" /checks/upgrade.sh /upgrade source
start "$new" source "$target"
[[ "$before" == "$(sql "$new" -Atc "$identity")" ]]
[[ $(sql "$new" -Atc "SELECT current_setting('server_version_num')::int / 10000") == 18 ]]
sql "$new" -Atc "$extensions"
sql "$new" < ../../../k8s/postgres/major-upgrade/finish.sql
roles "$new"
sql "$new" -Atc "$extensions"
docker exec -i -e PGPASSWORD=synthetic "$new" psql -X -v ON_ERROR_STOP=1 \
  -h 127.0.0.1 -U navigator_app -d navigator < extension-upgrade-check.sql

# Prove the untouched source, kept as source16, is still a valid rollback target.
docker stop "$new" >/dev/null
docker rm -f "$old" >/dev/null
start "$old" source16 "$source"
[[ "$before" == "$(sql "$old" -Atc "$identity")" ]]
[[ $(sql "$old" -Atc "SELECT ST_SRID(location) FROM public.extension_smoke") == 4326 ]]

if [[ -n ${3:-} ]]; then
  docker tag "$name" "$3"
fi
