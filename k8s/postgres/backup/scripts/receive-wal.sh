#!/bin/sh
# Stream WAL from navigator-postgres into the local spool through a physical
# replication slot. The slot makes the server keep each segment until it has
# been spooled here; the server's max_slot_wal_keep_size bounds that hold.
# Connection settings (verify-full TLS, the navigator_backup login) come from
# the libpq PG* environment.
set -eu
slot=navigator_wal_archive
spool=/wal/spool
query() {
  PGCONNECT_TIMEOUT=10 psql --dbname=postgres --no-psqlrc --no-align \
    --tuples-only --set=ON_ERROR_STOP=1 --command="$1"
}

# An invalidated slot still exists, so --if-not-exists cannot repair it. Its
# restart_lsn is gone: the segments after the last archived one were removed.
# Recover by recording the gap, discarding the unrecoverable in-progress
# segment, recreating the slot, and asking the uploader for a new base backup.
newest_partial() {
  find "$spool" -maxdepth 1 -name '*.partial' | sort | tail -n 1
}

# The uploader removes each finished segment after copying it and touches
# /wal/last-upload after copying the in-progress one.
drained() {
  [ -z "$(find "$spool" -maxdepth 1 -name '????????????????????????')" ] || return 1
  partial="$(newest_partial)"
  [ -z "$partial" ] || [ -n "$(find /wal/last-upload -newer "$partial" 2>/dev/null)" ]
}

recover() {
  waited=0
  until drained; do
    if [ "$waited" -ge "${DRAIN_TIMEOUT_SECONDS:-900}" ]; then
      echo 'postgres_wal_slot_recovery_blocked: the uploader has not drained the spool' >&2
      exit 1
    fi
    sleep 5
    waited=$((waited + 5))
  done
  partial="$(newest_partial)"
  gap_start=unknown
  if [ -n "$partial" ]; then
    gap_start="$(query "SELECT '0/0'::pg_lsn + segment_number * setting::numeric
      FROM pg_catalog.pg_split_walfile_name('$(basename "$partial" .partial)'),
           pg_catalog.pg_settings WHERE name = 'wal_segment_size'")"
  fi
  # Written before the slot is dropped, so a restart partway through still
  # leaves the gap record for the uploader.
  printf '%s\n' "$gap_start" > /wal/gap.tmp
  mv /wal/gap.tmp /wal/gap
  find "$spool" -maxdepth 1 -name '*.partial' -exec rm -f {} +
  pg_receivewal --slot="$slot" --drop-slot
  pg_receivewal --slot="$slot" --create-slot
  # The new slot reserves no WAL until streaming starts, at the segment
  # holding the current flush position.
  gap_end="$(query 'SELECT pg_catalog.pg_current_wal_flush_lsn()')"
  echo "postgres_wal_gap: WAL from ${gap_start} to ${gap_end} is not archived;" \
    'point-in-time recovery inside it needs a base backup taken after it' >&2
}

if ! slot_state="$(query "
    SELECT CASE WHEN wal_status = 'lost' OR invalidation_reason IS NOT NULL
                THEN 'lost' ELSE 'usable' END
    FROM pg_catalog.pg_replication_slots
    WHERE slot_name = '$slot'")"; then
  echo 'postgres_wal_slot_probe_failed' >&2
  exit 1
fi
mkdir -p "$spool"
case "$slot_state" in
  lost)
    echo 'postgres_wal_slot_invalidated: recovering the slot' >&2
    recover
    ;;
  ''|usable) ;;
  *)
    echo 'postgres_wal_slot_probe_failed: unexpected slot state' >&2
    exit 1
    ;;
esac

pg_receivewal --slot="$slot" --create-slot --if-not-exists
exec pg_receivewal --slot="$slot" --directory="$spool" --synchronous --verbose
