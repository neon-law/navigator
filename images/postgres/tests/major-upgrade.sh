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
checksums=$(sql "$old" -Atc "SHOW data_checksums")
settings=$(sql "$old" -Atc "
  SELECT datlocprovider, datcollate, datctype, pg_encoding_to_char(encoding)
  FROM pg_database WHERE datname = 'template0'")
IFS='|' read -r provider locale ctype encoding <<< "$settings"
if [[ "$provider" != c ]]; then
  echo 'The PostgreSQL rehearsal requires a libc source cluster.' >&2
  exit 1
fi
source_extensions=$(sql "$old" -Atc "SELECT json_object_agg(extname, extversion) FROM pg_extension WHERE extname IN ('age','vector','postgis')")
sql "$old" -Atc "$extensions"
docker stop "$old" >/dev/null

docker run --rm --user postgres --entrypoint sh -e "CHECKSUMS=$checksums" \
    -e "SOURCE_COLLATE=$locale" -e "SOURCE_CTYPE=$ctype" -e "SOURCE_ENCODING=$encoding" \
    -e "SOURCE_EXTENSIONS=$source_extensions" -v "$PWD:/checks:ro" \
    -v "$volume:/upgrade" -w /upgrade "$name" -ec '
    checksum_flag=--no-data-checksums
    if [ "$CHECKSUMS" = on ]; then checksum_flag=--data-checksums; fi
    options="-c listen_addresses= -c unix_socket_directories=/tmp -c archive_mode=off"
    /usr/lib/postgresql/18/bin/initdb -D new --locale-provider=libc \
      --lc-collate="$SOURCE_COLLATE" --lc-ctype="$SOURCE_CTYPE" --encoding="$SOURCE_ENCODING" \
      --auth-host=scram-sha-256 "$checksum_flag"
    /usr/lib/postgresql/18/bin/pg_ctl -D new -l /upgrade/new.log -w -o "$options" start
    /usr/lib/postgresql/18/bin/psql -X -h /tmp -d postgres -v ON_ERROR_STOP=1 \
      -v "source_extensions=$SOURCE_EXTENSIONS" -f /checks/extension-upgrade-paths.sql
    /usr/lib/postgresql/18/bin/pg_ctl -D new -m fast -w stop

    cp -a source old
    /usr/lib/postgresql/16/bin/pg_ctl -D old -l /upgrade/old.log -w -o "$options" start
    /usr/lib/postgresql/16/bin/psql -X -h /tmp -d navigator -v ON_ERROR_STOP=1 -f /checks/age-prepare-major.sql
    /usr/lib/postgresql/16/bin/pg_ctl -D old -m fast -w stop
    upgrade() {
      /usr/lib/postgresql/18/bin/pg_upgrade \
        --old-bindir=/usr/lib/postgresql/16/bin --new-bindir=/usr/lib/postgresql/18/bin \
        --old-datadir=/upgrade/old --new-datadir=/upgrade/new --socketdir=/tmp "$@"
    }
    upgrade --check
    upgrade --copy
    cmp source/PG_VERSION old/PG_VERSION
'
start "$new" new "$target"
[[ "$before" == "$(sql "$new" -Atc "$identity")" ]]
[[ $(sql "$new" -Atc "SELECT current_setting('server_version_num')::int / 10000") == 18 ]]
sql "$new" -Atc "$extensions"
roles "$new"
sql "$new" -c "SELECT ag_catalog.age_finish_pg_upgrade()"
sql "$new" -Atc "$extensions"
docker exec -i -e PGPASSWORD=synthetic "$new" psql -X -v ON_ERROR_STOP=1 \
  -h 127.0.0.1 -U navigator_app -d navigator < extension-upgrade-check.sql

# Prove the unchanged source is still a valid rollback target.
docker start "$old" >/dev/null
for _ in $(seq 1 60); do
  if docker exec "$old" pg_isready -h 127.0.0.1 -U postgres -d navigator >/dev/null 2>&1; then break; fi
  sleep 1
done
[[ "$before" == "$(sql "$old" -Atc "$identity")" ]]
[[ $(sql "$old" -Atc "SELECT ST_SRID(location) FROM public.extension_smoke") == 4326 ]]

if [[ -n ${3:-} ]]; then
  docker tag "$name" "$3"
fi
