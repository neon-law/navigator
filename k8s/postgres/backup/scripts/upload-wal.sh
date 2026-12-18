#!/bin/bash
# Copy each finished WAL segment to the deployment's backup bucket, then drop
# it from the spool. The in-progress `.partial` segment is re-copied whenever
# it changes, so the archive trails the server by at most one interval.
# A failed copy exits the container; the spool keeps the segment for the retry.
# After the receiver recovers an invalidated slot it leaves /wal/gap; the
# uploader records it as gap/<epoch> beside wal/, and the backup health probe
# alerts until a base backup completes after it.
set -euo pipefail
shopt -s nullglob
root="gs://${BACKUP_BUCKET}/${POD_NAMESPACE}/${POSTGRES_ARCHIVE}"
destination="$root/wal"
interval="${UPLOAD_INTERVAL_SECONDS:-60}"
last_partial=""
while true; do
  for segment in /wal/spool/???????????????????????? /wal/spool/*.history; do
    gcloud storage cp --no-clobber --quiet "$segment" "$destination/"
    rm -f -- "$segment"
  done
  # The receiver renames a `.partial` once its segment is finished, which can
  # happen mid-copy; the next pass uploads the finished segment instead.
  for partial in /wal/spool/*.partial; do
    digest="$(basename "$partial") $(md5sum < "$partial" 2>/dev/null)" || continue
    if [ "$digest" != "$last_partial" ]; then
      if ! gcloud storage cp --quiet "$partial" "$destination/"; then
        [ ! -e "$partial" ] || exit 1
        continue
      fi
      last_partial="$digest"
    fi
  done
  date -u +%s > /wal/last-upload
  if [ -e /wal/gap ]; then
    gcloud storage cp --no-clobber --quiet /wal/gap "$root/gap/$(date -u -r /wal/gap +%s)"
    rm -f /wal/gap
  fi
  sleep "$interval"
done
