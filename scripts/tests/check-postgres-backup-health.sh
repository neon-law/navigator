#!/usr/bin/env bash
# The backup health probe reports stale base backups and WAL, an unclosed WAL
# gap, and an unreadable bucket, in its termination message. It runs in the pinned uploader image.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
cat > "$scratch/gcloud" <<'GCLOUD'
#!/bin/sh
[ -z "${STUB_FAIL:-}" ] || exit 1
case "$4" in
  */base/*) [ -z "$STUB_BASE" ] || date -u -d "@$(( $(date -u +%s) - STUB_BASE ))" +%Y-%m-%dT%H:%M:%S+0000 ;;
  */wal/*) [ -z "$STUB_WAL" ] || date -u -d "@$(( $(date -u +%s) - STUB_WAL ))" +%Y-%m-%dT%H:%M:%S+0000 ;;
  */gap/*) [ -z "$STUB_GAP" ] || date -u -d "@$(( $(date -u +%s) - STUB_GAP ))" +%Y-%m-%dT%H:%M:%S+0000 ;;
esac
GCLOUD
chmod +x "$scratch/gcloud"
image="$(awk '/name: google-cloud-cli/ { found = 1 } found && /newName:/ { name = $2 }
  found && /digest:/ { print name "@" $2; exit }' k8s/postgres/backup/kustomization.yaml)"
probe() {
  docker run --rm --entrypoint bash --volume "$scratch:/stub" \
    --volume "$PWD/k8s/postgres/backup/scripts:/scripts:ro" --env PATH=/stub:/usr/bin:/bin \
    --env BACKUP_BUCKET=example --env POD_NAMESPACE=example --env POSTGRES_ARCHIVE=example \
    --env TERMINATION_LOG="/stub/message-$case" --env STUB_BASE="$1" --env STUB_WAL="$2" \
    --env STUB_GAP="$3" --env STUB_FAIL="${4:-}" "$image" /scripts/check-backup-health.sh
}
case=0
expect() {
  case=$((case + 1))
  if probe "$1" "$2" "$3" "${5:-}" > /dev/null 2>&1; then
    test -z "$4"
  else
    test "$(cat "$scratch/message-$case")" = "$4"
  fi
}
expect 3600 60 '' ''
expect 3600 60 7200 ''
expect 3600 60 600 'the WAL archive has a gap that no base backup has closed'
expect '' 60 600 'no base backup has completed in 26 hours;the WAL archive has a gap that no base backup has closed'
expect $((27 * 3600)) '' '' 'no base backup has completed in 26 hours;no WAL has been archived in 30 minutes'
expect '' 60 '' 'no base backup has completed in 26 hours'
expect 3600 $((31 * 60)) '' 'no WAL has been archived in 30 minutes'
expect 3600 60 '' 'the backup bucket could not be read' fail
echo 'backup health probe reports each stale source and an unclosed gap'
