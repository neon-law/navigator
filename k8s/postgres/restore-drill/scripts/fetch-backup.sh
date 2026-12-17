#!/bin/bash
# Download one completed base backup (the newest unless RESTORE_BASE_BACKUP
# names a UTC stamp) and the archived WAL into the drill's scratch claim.
set -euo pipefail
# The stable operations signal for a drill that fails while fetching.
trap 'status=$?; [ "$status" = 0 ] || echo "postgres_restore_drill_failed: fetch exited $status" >&2' EXIT
root="gs://${BACKUP_BUCKET}/${POD_NAMESPACE}/${POSTGRES_ARCHIVE}"
base="${RESTORE_BASE_BACKUP:-latest}"
if [ "$base" = latest ]; then
  base="$(gcloud storage ls "$root/base/*/_COMPLETE" \
    | sed -E 's#.*/base/([^/]+)/_COMPLETE$#\1#' | sort | tail -n 1)"
fi
if [ -z "$base" ]; then
  echo "no completed base backup under $root/base" >&2
  exit 1
fi
marker=$(gcloud storage cat "$root/base/$base/_COMPLETE")
checksum_prefix="$base"$'\n'sha256:
case "$marker" in
  "$base") manifest_hash="" ;; # Older backups recorded only the stamp.
  "$checksum_prefix"*)
    manifest_hash="${marker#"$checksum_prefix"}"
    [[ "$manifest_hash" =~ ^[0-9a-f]{64}$ ]] || { echo "invalid base backup checksum" >&2; exit 1; }
    ;;
  *) echo "invalid base backup completion marker" >&2; exit 1 ;;
esac
mkdir -p /restore/base /restore/wal
gcloud storage cp --recursive --quiet "$root/base/$base/*" /restore/base/
if [ -n "$manifest_hash" ]; then
  (
    cd /restore/base
    printf '%s  SHA256SUMS\n' "$manifest_hash" | sha256sum --check --strict -
    if [ ! -s SHA256SUMS ] || grep -Eqv '^[0-9a-f]{64}  [[:alnum:]][[:alnum:]_.-]*$' SHA256SUMS; then
      echo "invalid base backup checksum inventory" >&2
      exit 1
    fi
    sha256sum --check --strict SHA256SUMS
  )
fi
if wal_objects="$(gcloud storage ls "$root/wal/" 2>/dev/null)"; then
  # The receiver replaces .partial generations while it streams. Read completed
  # objects in bulk, then fetch any missing tail by name so a refresh can retry.
  CLOUDSDK_STORAGE_PROCESS_COUNT=1 CLOUDSDK_STORAGE_THREAD_COUNT=1 \
    gcloud storage rsync --quiet --exclude='.*[.]partial$' "$root/wal" /restore/wal
  while IFS= read -r object; do
    case "$object" in
      "$root"/wal/*.partial) ;;
      *) continue ;;
    esac
    partial="${object##*/}"
    segment="${partial%.partial}"
    [ ! -f "/restore/wal/$segment" ] || continue
    for attempt in 1 2 3; do
      if gcloud storage cp --quiet "$object" "/restore/wal/$partial" ||
         gcloud storage cp --quiet "${object%.partial}" "/restore/wal/$segment"; then
        break
      fi
      if [ "$attempt" = 3 ]; then
        echo "could not fetch archived WAL segment $segment" >&2
        exit 1
      fi
      sleep 2
    done
  done <<< "$wal_objects"
fi
# The Cloud SDK and PostgreSQL images use different named UIDs. The pod's
# shared fsGroup owns these directories; recovery must read the downloads
# and create a finished-segment copy beside an in-progress WAL segment.
chmod -R g+rX /restore/base /restore/wal
chmod g+w /restore/wal
printf '%s\n' "$base" > /restore/base-stamp
echo "fetched base backup $base and $(find /restore/wal -type f | wc -l) archived WAL file(s)"
