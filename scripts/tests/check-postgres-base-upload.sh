#!/usr/bin/env bash
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
export PATH="$scratch:$PATH"
export BACKUP_BUCKET=synthetic-backups POD_NAMESPACE=example POSTGRES_ARCHIVE=postgres
export CALLS="$scratch/calls"

cat > "$scratch/gcloud" <<'CLOUD'
#!/bin/bash
set -euo pipefail
[[ "$1 $2" == 'storage cp' ]]
[[ " $* " == *' --if-generation-match=0 '* ]] || exit 1
case "${*: -1}" in
  */_COMPLETE)
    read -r stamp
    [[ "$stamp" == 20260101T000000Z ]]
    echo marker >> "$CALLS"
    ;;
  */base/20260101T000000Z/)
    echo backup >> "$CALLS"
    [[ "${UPLOAD_ERROR:-}" != collision ]]
    ;;
  *) exit 1 ;;
esac
CLOUD
chmod +x "$scratch/gcloud"

run_upload() {
  bash -c '
    cat() {
      test "$1" = /backup/stamp
      printf "%s\n" 20260101T000000Z
    }
    source k8s/postgres/backup/scripts/upload-base-backup.sh
  '
}

run_upload
printf 'backup\nmarker\n' | cmp - "$CALLS"
rm "$CALLS"
if UPLOAD_ERROR=collision run_upload; then
  echo 'base upload precondition failure published a completion marker' >&2
  exit 1
fi
printf 'backup\n' | cmp - "$CALLS"
