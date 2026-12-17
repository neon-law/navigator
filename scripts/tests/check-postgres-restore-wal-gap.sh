#!/usr/bin/env bash
# The restore drill fails when a WAL segment is missing from the middle of the
# archive. Builds a staging-style archive in the drill's own pinned PostgreSQL
# image: a compressed tar base backup, then archived WAL past it, with one
# segment between the backup and the archive's newest removed.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
image="$(awk '/newName:/ {name=$2} /digest: sha256:/ {print name "@" $2; exit}' \
  k8s/postgres/restore-drill/kustomization.yaml)"
docker run --rm -i --user postgres --entrypoint bash \
  --volume "$PWD/k8s/postgres/restore-drill:/drill:ro" "$image" -s <<'INNER'
set -euo pipefail
work=$(mktemp -d)
sock="$work/sock"
mkdir "$sock" "$work/archive"
initdb --pgdata="$work/source" --username=postgres --auth=trust > /dev/null
cat >> "$work/source/postgresql.conf" <<CONF
listen_addresses = ''
unix_socket_directories = '$sock'
wal_level = replica
archive_mode = on
archive_command = 'cp %p $work/archive/%f'
CONF
pg_ctl --pgdata="$work/source" --log="$work/source.log" --wait start > /dev/null
sql() { psql --host="$sock" --username=postgres --dbname=postgres --no-psqlrc -qAtc "$1"; }
sql 'CREATE DATABASE navigator'
pg_basebackup --host="$sock" --username=postgres --pgdata="$work/base" \
  --format=tar --gzip --wal-method=stream --checkpoint=fast
for table in 1 2 3 4; do
  sql "CREATE TABLE fixture_$table AS SELECT generate_series(1, 1000) AS n"
  sql 'SELECT pg_switch_wal()' > /dev/null
done
# A clean shutdown archives every finished segment before it exits.
pg_ctl --pgdata="$work/source" --mode=fast --wait stop > /dev/null

drill() {
  rm -rf "$work/restore"
  mkdir -p "$work/restore/wal"
  cp -R "$work/base" "$work/restore/base"
  cp "$work/archive/"* "$work/restore/wal/"
  printf 'synthetic\n' > "$work/restore/base-stamp"
  sed -e "s#/etc/navigator/postgres/drill#/drill#g" -e "s#/restore#$work/restore#g" \
    /drill/scripts/restore.sh > "$work/restore.sh"
  "$@"
  sh "$work/restore.sh" > "$work/output" 2>&1
}

# The complete archive replays to its newest segment and passes.
if ! drill true; then
  cat "$work/output" >&2
  echo "the drill refused the complete archive" >&2
  exit 1
fi
grep -q 'postgres_restore_drill_passed: base_backup=synthetic' "$work/output"

segments=$(ls "$work/archive" | grep -E '^[0-9A-F]{24}$' | sort)
gap=$(printf '%s\n' "$segments" | tail -n 3 | head -n 1)
if drill rm "$work/restore/wal/$gap"; then
  echo "the drill passed with segment $gap missing from the archive" >&2
  exit 1
fi
grep -q 'replay stopped at segment' "$work/output"
grep -q 'postgres_restore_drill_failed: restore' "$work/output"
echo "the drill refused an archive missing segment $gap"
INNER
