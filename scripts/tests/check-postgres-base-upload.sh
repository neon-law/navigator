#!/usr/bin/env bash
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
export PATH="$scratch:$PATH"
export BACKUP_BUCKET=synthetic-backups POD_NAMESPACE=example POSTGRES_ARCHIVE=postgres
export CALLS="$scratch/calls"
export SYNTHETIC_BACKUP="$scratch/backup"
mkdir "$SYNTHETIC_BACKUP"
printf 'synthetic archive bytes\n' > "$SYNTHETIC_BACKUP/base.tar.gz"

cat > "$scratch/gcloud" <<'CLOUD'
#!/bin/bash
set -euo pipefail
[[ "$1 $2" == 'storage cp' ]]
[[ " $* " == *' --if-generation-match=0 '* ]] || exit 1
case "${*: -1}" in
  */_COMPLETE)
    read -r stamp
    [[ "$stamp" == 20260101T000000Z ]]
    read -r manifest
    [[ "$manifest" == "sha256:$(command cat "$CALLS.digest")" ]]
    echo marker >> "$CALLS"
    ;;
  */SHA256SUMS)
    echo evidence >> "$CALLS"
    [[ "${UPLOAD_ERROR:-}" != evidence ]] || exit 1
    evidence_file="${@: -2:1}"
    grep -Eq '^[a-f0-9]{64}  base[.]tar[.]gz$' "$evidence_file" || exit 1
    sha256sum "$evidence_file" | cut -d ' ' -f 1 > "$CALLS.digest"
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
    cd() {
      test "$1" = /backup/base
      builtin cd "$SYNTHETIC_BACKUP"
    }
    source k8s/postgres/backup/scripts/upload-base-backup.sh
  '
}

run_upload
printf 'backup\nevidence\nmarker\n' | cmp - "$CALLS"
rm "$CALLS"
if UPLOAD_ERROR=collision run_upload; then
  echo 'base upload precondition failure published a completion marker' >&2
  exit 1
fi
printf 'backup\n' | cmp - "$CALLS"

rm "$CALLS"
if UPLOAD_ERROR=evidence run_upload; then
  echo 'missing checksum evidence published a completion marker' >&2
  exit 1
fi
printf 'backup\nevidence\n' | cmp - "$CALLS"
