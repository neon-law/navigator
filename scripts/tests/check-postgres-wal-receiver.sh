#!/usr/bin/env bash
# The WAL receiver refuses an unreadable slot, streams on a usable or absent
# one, and recovers an invalidated one against a disposable PostgreSQL server
# from the pinned backup image.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
scratch=$(mktemp -d)
container="navigator-wal-receiver-check-$$"
trap 'docker rm -f "$container" >/dev/null 2>&1 || true; rm -rf "$scratch"' EXIT
mkdir "$scratch/bin"
export CALLS="$scratch/calls"
receiver=k8s/postgres/backup/scripts/receive-wal.sh

cat > "$scratch/bin/psql" <<'SQL'
#!/bin/sh
case "${SLOT_STATE:?}" in
  unavailable) exit 1 ;;
  absent) exit 0 ;;
  *) printf '%s\n' "$SLOT_STATE" ;;
esac
SQL
cat > "$scratch/bin/mkdir" <<'MKDIR'
#!/bin/sh
exit 0
MKDIR
cat > "$scratch/bin/pg_receivewal" <<'RECEIVE'
#!/bin/sh
printf '%s\n' "$*" >> "$CALLS"
RECEIVE
chmod +x "$scratch/bin/"*

if PATH="$scratch/bin:$PATH" SLOT_STATE=unavailable sh "$receiver" > "$scratch/output" 2>&1; then
  echo 'receiver admitted an unreadable slot state' >&2
  exit 1
fi
test ! -e "$CALLS"
grep -q 'postgres_wal_slot_probe_failed' "$scratch/output"
for state in absent usable; do
  PATH="$scratch/bin:$PATH" SLOT_STATE="$state" sh "$receiver"
  test "$(wc -l < "$CALLS" | tr -d ' ')" = 2
  grep -q -- '--create-slot' "$CALLS"
  grep -q -- '--synchronous' "$CALLS"
  rm "$CALLS"
done

# Recovery runs the shipped scripts in the pinned image against a server with
# 1 MB segments and a 4 MB slot cap. gcloud copies into /archive, so the
# uploaded gap record lands at /archive/gap.
kustomization=k8s/postgres/backup/kustomization.yaml
image="$(awk '/name: navigator\/postgres/ { found = 1 } found && /newName:/ { name = $2 }
  found && /digest:/ { print name "@" $2; exit }' "$kustomization")"
mkdir "$scratch/stub"
cat > "$scratch/stub/gcloud" <<'GCLOUD'
#!/bin/sh
for argument; do source="$destination"; destination="$argument"; done
cp "$source" /archive/
GCLOUD
# The receiver renames a finished `.partial` between the uploader's glob and
# its copy; this stub plays that race on every `.partial`.
mkdir "$scratch/race"
cat > "$scratch/race/gcloud" <<'GCLOUD'
#!/bin/sh
rm -f /wal/spool/*.partial
exit 1
GCLOUD
chmod +x "$scratch/stub/"* "$scratch/race/"*
docker run --detach --name "$container" --entrypoint sleep \
  --volume "$PWD/k8s/postgres/backup/scripts:/etc/navigator/postgres/scripts:ro" \
  --volume "$scratch/stub:/stub:ro" --volume "$scratch/race:/race:ro" "$image" infinity > /dev/null
docker exec "$container" sh -c 'mkdir /wal /archive && chown postgres /wal /archive'
in_container() { docker exec --user postgres --env PGHOST=/tmp --env PGUSER=postgres "$container" "$@"; }
stop_process() {
  in_container sh -c 'for process in /proc/[0-9]*; do
    if tr "\0" " " < "$process/cmdline" 2>/dev/null | grep -q "$0"; then
      kill "${process#/proc/}"
    fi
  done' "$1"
}

in_container sh -c 'mkdir /wal/spool && touch /wal/spool/000000010000000000000001.partial'
docker exec --detach --user postgres --env PATH="/race:/usr/bin:/bin" --env BACKUP_BUCKET=example \
  --env POD_NAMESPACE=example --env POSTGRES_ARCHIVE=example --env UPLOAD_INTERVAL_SECONDS=1 \
  "$container" sh -c 'bash /etc/navigator/postgres/scripts/upload-wal.sh > /tmp/race.log 2>&1'
for _ in $(seq 30); do in_container test -e /wal/last-upload && break; sleep 1; done
in_container test -e /wal/last-upload || {
  echo 'the uploader exited when a .partial segment was renamed under it' >&2
  in_container cat /tmp/race.log >&2
  exit 1
}
stop_process '^bash /etc/navigator/postgres/scripts/upload-wal.sh'
in_container rm -rf /wal/spool /wal/last-upload
in_container sh -c 'initdb --pgdata=/tmp/pg --wal-segsize=1 --username=postgres --auth=trust > /dev/null &&
  pg_ctl --pgdata=/tmp/pg --log=/tmp/pg.log --wait start --options="-c listen_addresses= \
    -c unix_socket_directories=/tmp -c max_slot_wal_keep_size=4MB -c wal_keep_size=0 \
    -c min_wal_size=2MB -c max_wal_size=4MB" > /dev/null'
sql() { in_container psql --dbname=postgres --no-psqlrc --tuples-only --no-align --command="$1"; }
start_receiver() {
  docker exec --detach --user postgres --env PGHOST=/tmp --env PGUSER=postgres \
    --env DRAIN_TIMEOUT_SECONDS=60 "$container" \
    sh -c 'sh /etc/navigator/postgres/scripts/receive-wal.sh >> /tmp/receive.log 2>&1'
}
generate_wal() {
  sql "SET client_min_messages = warning; CREATE TABLE IF NOT EXISTS filler (body text);
       INSERT INTO filler SELECT repeat('x', 1000) FROM generate_series(1, 1000);
       SELECT pg_switch_wal(); CHECKPOINT;" > /dev/null
}
wait_for() {
  for _ in $(seq 120); do
    if eval "$1"; then return 0; fi
    sleep 1
  done
  echo "timed out waiting for: $1" >&2
  in_container sh -c 'cat /tmp/receive.log /tmp/upload.log; ls -l /wal/spool /archive' >&2
  exit 1
}
archived() { in_container sh -c 'ls /archive' | grep -c '^[0-9A-F]\{24\}$' || true; }

start_receiver
docker exec --detach --user postgres --env PATH="/stub:/usr/bin:/bin" --env BACKUP_BUCKET=example \
  --env POD_NAMESPACE=example --env POSTGRES_ARCHIVE=example --env UPLOAD_INTERVAL_SECONDS=1 \
  "$container" sh -c 'bash /etc/navigator/postgres/scripts/upload-wal.sh > /tmp/upload.log 2>&1'
wait_for '[ "$(sql "SELECT active FROM pg_replication_slots")" = t ]'
generate_wal
wait_for '[ "$(archived)" -ge 1 ]'

# The pod has no pkill: stop the receiver through /proc, as an operator would.
stop_process '^[^ ]*pg_receivewal '
wait_for '[ "$(sql "SELECT active FROM pg_replication_slots")" = f ]'
for _ in $(seq 40); do
  [ "$(sql "SELECT wal_status FROM pg_replication_slots")" = lost ] && break
  generate_wal
done
test "$(sql "SELECT wal_status FROM pg_replication_slots")" = lost
before="$(archived)"
# READ_REPLICATION_SLOT reports an invalidated slot exactly as a never-used
# one, so the receiver reads wal_status from pg_replication_slots instead.
test "$(in_container psql 'dbname=postgres replication=database' --no-psqlrc --tuples-only \
  --no-align --command='READ_REPLICATION_SLOT navigator_wal_archive')" = 'physical||'

start_receiver
wait_for 'in_container grep -q "^postgres_wal_gap: WAL from [0-9A-F]*/[0-9A-F]* to [0-9A-F]*/[0-9A-F]* " /tmp/receive.log'
wait_for '[ "$(sql "SELECT active::text || wal_status FROM pg_replication_slots")" = truereserved ]'
wait_for 'in_container grep -q "^[0-9A-F]*/[0-9A-F]*$" /archive/gap'
wait_for '! in_container test -e /wal/gap'
generate_wal
wait_for '[ "$(archived)" -gt "$before" ]'
in_container grep -E "^postgres_wal_(slot_invalidated|gap)" /tmp/receive.log
echo 'WAL receiver recovered an invalidated slot and resumed archiving'
