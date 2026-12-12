#!/usr/bin/env bash
# Exercise an actual older published image on a retained volume, then initialized
# application grants, fresh install, repeated convergence, and logical recovery.
set -euo pipefail
cd "$(dirname "$0")"
old=${1:?older image reference}
candidate=${2:?candidate image reference}
name="navigator-extension-upgrade-${RANDOM}-$$"
old_container="$name-old"
new_container="$name-new"
volume="$name-data"
vector_sql=$(mktemp)
cleanup() {
  docker rm -f "$old_container" "$new_container" >/dev/null 2>&1 || true
  docker volume rm "$volume" >/dev/null 2>&1 || true
  rm -f "$vector_sql"
}
trap cleanup EXIT

start() {
  docker run -d --name "$1" -e POSTGRES_PASSWORD=synthetic -e POSTGRES_DB=navigator \
    -e PGDATA=/var/lib/postgresql/data/pgdata -v "$volume:/var/lib/postgresql/data" "$2" >/dev/null
  for _ in $(seq 1 60); do
    if docker exec "$1" pg_isready -h 127.0.0.1 -U postgres -d navigator >/dev/null 2>&1; then return; fi
    sleep 1
  done
  docker logs "$1"
  return 1
}
psql_in() {
  docker exec -i "$1" psql -X -v ON_ERROR_STOP=1 -U postgres -d "$2" "${@:3}"
}
roles() {
  psql_in "$1" "$2" -v "navigator_database=$2" < ../../../k8s/postgres/access/roles.sql
}
secrets() {
  docker exec "$1" sh -ec '
    for role in app migrator backup; do
      mkdir -p /etc/navigator/postgres/"$role"
      printf synthetic > /etc/navigator/postgres/"$role"/password
    done'
}

start "$old_container" "$old"
secrets "$old_container"
roles "$old_container" navigator
# The historical image ships PostGIS 3.6. Its vector binary also supports the
# preceding SQL release. Install that release's verified DDL before seeding data.
curl -fsSL --retry 3 https://raw.githubusercontent.com/pgvector/pgvector/v0.8.6/sql/vector.sql -o "$vector_sql"
printf '7fb5bb279ef83bf9204bfac7405bb5c9a05e49f5ac7d64d1eb4464d103b80f32  %s\n' "$vector_sql" |
  shasum -a 256 -c
docker cp "$vector_sql" "$old_container:/usr/share/postgresql/16/extension/vector--0.8.6.sql"
docker exec "$old_container" chmod 644 /usr/share/postgresql/16/extension/vector--0.8.6.sql
psql_in "$old_container" navigator -c "DROP EXTENSION vector; CREATE EXTENSION vector VERSION '0.8.6';"
psql_in "$old_container" navigator < extension-upgrade-seed.sql
psql_in "$old_container" navigator -Atc \
  "SELECT extname, extversion FROM pg_extension WHERE extname IN ('age','vector','postgis') ORDER BY extname"
old_postgis=$(psql_in "$old_container" navigator -Atc "SELECT extversion FROM pg_extension WHERE extname = 'postgis'")
docker stop "$old_container" >/dev/null

start "$new_container" "$candidate"
secrets "$new_container"
roles "$new_container" navigator
roles "$new_container" navigator
updated_postgis=$(psql_in "$new_container" navigator -Atc "SELECT extversion FROM pg_extension WHERE extname = 'postgis'")
[[ "$old_postgis" != "$updated_postgis" ]]
[[ $(psql_in "$new_container" navigator -Atc "SELECT extversion FROM pg_extension WHERE extname = 'vector'") != 0.8.6 ]]
verify() {
  docker exec -i -e PGPASSWORD=synthetic "$new_container" psql -X -v ON_ERROR_STOP=1 \
    -h 127.0.0.1 -U navigator_app -d "$1" < extension-upgrade-check.sql
}
verify navigator
docker exec "$new_container" createdb -U postgres navigator_restore
docker exec "$new_container" pg_dump -U postgres -d navigator -Fc | \
  docker exec -i "$new_container" pg_restore -U postgres -d navigator_restore --exit-on-error
roles "$new_container" navigator_restore
verify navigator_restore
docker exec "$new_container" createdb -U postgres navigator_fresh
roles "$new_container" navigator_fresh
[[ $(psql_in "$new_container" navigator_fresh -Atc \
  "SELECT count(*) FROM pg_available_extensions
   WHERE name IN ('age','vector','postgis') AND installed_version = default_version") == 3 ]]
