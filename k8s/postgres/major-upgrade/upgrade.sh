#!/bin/bash
# Upgrade the stopped cluster at <root>/<cluster> to this image's PostgreSQL
# major in copy mode. The source binaries sit beside the target's under
# /usr/lib/postgresql/<major>. The source directory is never written: it is
# kept as <cluster><old major> for rollback, and the upgraded cluster takes its
# name. Re-running after a failure starts over; after success it does nothing.
set -euo pipefail
root=${1:?data root}
cluster=${2:-pgdata}
checks=${CHECKS:-$(dirname "$0")}
cd "$root"
target=$(ls /usr/lib/postgresql | sort -n | tail -n 1)
if [[ ! -d "$cluster" && -d upgrade-target ]]; then
  mv upgrade-target "$cluster"
fi
source=$(cat "$cluster/PG_VERSION")
if [[ "$source" == "$target" ]]; then
  echo "$cluster is already PostgreSQL $target"
  exit 0
fi
[[ ! -e "$cluster$source" ]] || { echo "$cluster$source already exists" >&2; exit 1; }
old=/usr/lib/postgresql/$source/bin
new=/usr/lib/postgresql/$target/bin
options="-c listen_addresses= -c unix_socket_directories=/tmp -c archive_mode=off"
sql() { "$1/psql" -X -h /tmp -U postgres -v ON_ERROR_STOP=1 "${@:2}"; }

rm -rf upgrade-source upgrade-target upgrade-extensions
cp -a "$cluster" upgrade-source
chmod 700 upgrade-source
"$old/pg_ctl" -D upgrade-source -l upgrade-source.log -w -o "$options" start
checksums=$(sql "$old" -d postgres -Atc 'SHOW data_checksums')
IFS='|' read -r provider locale ctype encoding <<< "$(sql "$old" -d postgres -Atc "
  SELECT datlocprovider, datcollate, datctype, pg_encoding_to_char(encoding)
  FROM pg_database WHERE datname = 'template0'")"
[[ "$provider" == c ]] || { echo 'The major upgrade requires a libc cluster.' >&2; exit 1; }
mkdir upgrade-extensions
for db in $(sql "$old" -d postgres -Atc "SELECT datname FROM pg_database WHERE datallowconn AND NOT datistemplate"); do
  sql "$old" -d "$db" -Atc "SELECT json_object_agg(extname, extversion) FROM pg_extension
    WHERE extname IN ('age','vector','postgis')" > "upgrade-extensions/$db"
  if grep -q '"age"' "upgrade-extensions/$db"; then
    sql "$old" -d "$db" -f "$checks/age-prepare-major.sql"
  fi
done
"$old/pg_ctl" -D upgrade-source -m fast -w stop

checksum_flag=--no-data-checksums
[[ "$checksums" != on ]] || checksum_flag=--data-checksums
"$new/initdb" -D upgrade-target -U postgres --locale-provider=libc --lc-collate="$locale" \
  --lc-ctype="$ctype" --encoding="$encoding" --auth-host=scram-sha-256 "$checksum_flag"
"$new/pg_ctl" -D upgrade-target -l upgrade-target.log -w -o "$options" start
for installed in upgrade-extensions/*; do
  [[ ! -s "$installed" || "$(cat "$installed")" == "" ]] || \
    sql "$new" -d postgres -v "source_extensions=$(cat "$installed")" -f "$checks/extension-upgrade-paths.sql"
done
"$new/pg_ctl" -D upgrade-target -m fast -w stop

upgrade() {
  "$new/pg_upgrade" --old-bindir="$old" --new-bindir="$new" --username=postgres \
    --old-datadir="$root/upgrade-source" --new-datadir="$root/upgrade-target" --socketdir=/tmp "$@"
}
upgrade --check
upgrade --copy
mv "$cluster" "$cluster$source"
mv upgrade-target "$cluster"
rm -rf upgrade-source upgrade-extensions
echo "upgraded $cluster from PostgreSQL $source to $target; $cluster$source is the untouched source"
