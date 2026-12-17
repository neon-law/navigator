#!/bin/sh
# Restore the fetched base backup into scratch storage, replay archived WAL to
# RECOVERY_TARGET_TIME (or to the end of the archive), promote, and print the
# verification report. The restored server listens only on a private socket:
# it never joins the live service.
set -eu
# Stable operations signals: postgres_restore_drill_failed on any failure,
# postgres_restore_drill_passed only after verification and a clean stop.
trap 'status=$?; [ "$status" -eq 0 ] || echo "postgres_restore_drill_failed: restore exited $status" >&2' EXIT
started="$(date -u +%s)"
pgdata=/restore/pgdata
rm -rf "$pgdata"
mkdir -m 700 "$pgdata"
tar -xzf /restore/base/base.tar.gz -C "$pgdata"
tar -xzf /restore/base/pg_wal.tar.gz -C "$pgdata/pg_wal"
# The newest segment is archived only as `.partial`; recovery reads it under
# its segment name when no finished copy exists.
for partial in /restore/wal/*.partial; do
  [ -e "$partial" ] || continue
  segment="${partial%.partial}"
  [ -e "$segment" ] || cp "$partial" "$segment"
done
touch "$pgdata/recovery.signal"
{
  echo "restore_command = 'cp /restore/wal/%f %p'"
  echo "recovery_target_action = 'promote'"
  if [ -n "${RECOVERY_TARGET_TIME:-}" ]; then
    echo "recovery_target_time = '${RECOVERY_TARGET_TIME}'"
  fi
} >> "$pgdata/postgresql.auto.conf"

pg_ctl --pgdata="$pgdata" --log=/restore/postgres.log --wait --timeout=7200 \
  --options="-c listen_addresses='' -c unix_socket_directories=/tmp -c ssl=off -c archive_mode=off" \
  start || { cat /restore/postgres.log >&2; exit 1; }
until [ "$(psql --host=/tmp --username=postgres --dbname=postgres --no-psqlrc -Atc 'SELECT pg_is_in_recovery()')" = f ]; do
  sleep 5
done
finished="$(date -u +%s)"

# Recovery stops at the first segment restore_command cannot find, so a gap in
# the archive would otherwise promote early and pass. Replaying to the end of
# the archive must reach its newest segment; the timeline prefix is ignored
# because promotion starts a new one.
if [ -z "${RECOVERY_TARGET_TIME:-}" ]; then
  newest="$(ls /restore/wal | grep -E '^[0-9A-F]{24}$' | cut -c9- | sort | tail -n 1)"
  replayed="$(psql --host=/tmp --username=postgres --dbname=postgres --no-psqlrc -Atc \
    "SELECT substr(pg_walfile_name(pg_last_wal_replay_lsn()), 9)")"
  if [ -n "$newest" ] && [ "$replayed" \< "$newest" ]; then
    echo "restore drill: replay stopped at segment $replayed before the archive's newest $newest" >&2
    exit 1
  fi
fi

# Only the provisioner-owned application naming contract is selected. The
# verifier rejects missing/foreign origin evidence for every native candidate.
contract="$(cat /etc/navigator/postgres/drill/native-origin-contract.json)"
psql --host=/tmp --username=postgres --dbname=postgres --no-psqlrc \
  --set=ON_ERROR_STOP=1 -Atc \
  "SELECT datname FROM pg_database WHERE NOT datistemplate AND
   (datname = 'navigator' OR datname ~ '^navigator_native_[0-9a-f]{32}$')
   ORDER BY datname" > /restore/application-databases
if [ ! -s /restore/application-databases ]; then
  echo 'restore drill: no sanctioned application database was recovered' >&2
  exit 1
fi
while IFS= read -r database; do
  echo "restore drill: verifying application database $database"
  psql --host=/tmp --username=postgres --dbname="$database" --no-psqlrc \
    --set=ON_ERROR_STOP=1 --set=native_origin_contract="$contract" \
    --file=/etc/navigator/postgres/drill/verify.sql
done < /restore/application-databases
if [ "$(psql --host=/tmp --username=postgres --dbname=postgres --no-psqlrc -Atc \
  "SELECT EXISTS (SELECT FROM pg_database WHERE datname = 'forgejo')")" = t ]; then
  echo "restore drill: verifying forgejo database"
  psql --host=/tmp --username=postgres --dbname=forgejo --no-psqlrc \
    --set=ON_ERROR_STOP=1 --set=native_origin_contract="$contract" \
    --file=/etc/navigator/postgres/drill/verify.sql
fi
pg_ctl --pgdata="$pgdata" --mode=fast stop
echo "postgres_restore_drill_passed: base_backup=$(cat /restore/base-stamp)" \
  "target=${RECOVERY_TARGET_TIME:-end-of-archive}" \
  "recovery_seconds=$((finished - started))"
