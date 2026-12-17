#!/bin/bash
# Check the backup archive's object metadata, never its contents: the newest
# base backup completion marker must be under 26 hours old, the newest WAL
# object under 30 minutes, and any WAL gap the receiver recorded must predate
# the newest completed base backup. A failure names each problem in the
# container's termination message, which the web application's backup monitor
# posts to ops.
set -uo pipefail
root="gs://${BACKUP_BUCKET}/${POD_NAMESPACE}/${POSTGRES_ARCHIVE}"
now="$(date -u +%s)"
problems=()
unreadable=
# Prints the newest creation time in epoch seconds, or nothing when no object matches.
newest() {
  local times
  times="$(gcloud storage objects list "$1" --format='value(creation_time)')" || return 1
  [ -z "$times" ] || date -u -d "$(sort <<< "$times" | tail -n 1)" +%s
}
base="$(newest "$root/base/*/_COMPLETE")" || unreadable=1
wal="$(newest "$root/wal/*")" || unreadable=1
gap="$(newest "$root/gap/*")" || unreadable=1
older_than() { [ -z "$1" ] || [ $((now - $1)) -gt "$2" ]; }
if older_than "$base" $((26 * 3600)); then
  problems+=("no base backup has completed in 26 hours")
fi
if older_than "$wal" $((30 * 60)); then
  problems+=("no WAL has been archived in 30 minutes")
fi
if [ -n "$gap" ] && { [ -z "$base" ] || [ "$gap" -gt "$base" ]; }; then
  problems+=("the WAL archive has a gap that no base backup has closed")
fi
[ -z "$unreadable" ] || problems=("the backup bucket could not be read")
if [ "${#problems[@]}" -gt 0 ]; then
  (IFS=';'; printf '%s' "${problems[*]}") > "${TERMINATION_LOG:-/dev/termination-log}"
  printf 'postgres_backup_stale: %s\n' "${problems[@]}" >&2
  exit 1
fi
echo 'postgres_backup_current'
