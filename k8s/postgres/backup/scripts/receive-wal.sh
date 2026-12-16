#!/bin/sh
# Stream WAL from navigator-postgres into the local spool through a physical
# replication slot. The slot makes the server keep each segment until it has
# been spooled here; the server's max_slot_wal_keep_size bounds that hold.
# Connection settings (verify-full TLS, the navigator_backup login) come from
# the libpq PG* environment.
set -eu
# An invalidated slot can still exist, so --if-not-exists cannot repair it.
# Refuse to stream across a known gap and emit a stable operations signal.
if ! slot_state="$(PGCONNECT_TIMEOUT=10 psql --dbname=postgres --no-psqlrc \
  --no-align --tuples-only --set=ON_ERROR_STOP=1 --command="
    SELECT CASE WHEN wal_status = 'lost' OR invalidation_reason IS NOT NULL
                THEN 'lost' ELSE 'usable' END
    FROM pg_catalog.pg_replication_slots
    WHERE slot_name = 'navigator_wal_archive'")"; then
  echo 'postgres_wal_slot_probe_failed' >&2
  exit 1
fi
case "$slot_state" in
  lost)
    echo 'postgres_wal_slot_invalidated: recover the slot and take a new base backup' >&2
    exit 1
    ;;
  ''|usable) ;;
  *)
    echo 'postgres_wal_slot_probe_failed: unexpected slot state' >&2
    exit 1
    ;;
esac

mkdir -p /wal/spool
pg_receivewal --slot=navigator_wal_archive --create-slot --if-not-exists
exec pg_receivewal --slot=navigator_wal_archive --directory=/wal/spool --synchronous --verbose
