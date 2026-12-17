#!/usr/bin/env bash
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
mkdir "$scratch/bin" "$scratch/source"
export PATH="$scratch/bin:$PATH" SOURCE="$scratch/source"
export BACKUP_BUCKET=synthetic-backups POD_NAMESPACE=example POSTGRES_ARCHIVE=postgres
export RESTORE_BASE_BACKUP=20260101T000000Z

cat > "$scratch/bin/gcloud" <<'CLOUD'
#!/bin/bash
set -euo pipefail
case "$1 $2" in
  'storage cat') cat "$SOURCE/_COMPLETE" ;;
  'storage cp') cp "$SOURCE/"* "${@: -1}" ;;
  'storage ls') exit 1 ;; # The self-contained synthetic base has no extra WAL.
  *) exit 1 ;;
esac
CLOUD
chmod +x "$scratch/bin/gcloud"
sed "s@/restore@$scratch/restore@g" k8s/postgres/restore-drill/scripts/fetch-backup.sh > "$scratch/fetch.sh"

# Verify a sealed base backup before it can become the selected restore.
printf 'synthetic backup\n' > "$SOURCE/base.tar.gz"
(cd "$SOURCE"; sha256sum base.tar.gz > SHA256SUMS)
manifest_hash=$(sha256sum "$SOURCE/SHA256SUMS")
printf '%s\nsha256:%s\n' "$RESTORE_BASE_BACKUP" "${manifest_hash%% *}" > "$SOURCE/_COMPLETE"
bash "$scratch/fetch.sh"
test -s "$scratch/restore/base-stamp"

rm -rf "$scratch/restore"
printf 'corrupt backup\n' > "$SOURCE/base.tar.gz"
if bash "$scratch/fetch.sh" > "$scratch/error" 2>&1; then
  echo "a corrupted sealed backup was admitted" >&2
  exit 1
fi
grep -q 'computed checksum did NOT match' "$scratch/error"
grep -q 'postgres_restore_drill_failed: fetch' "$scratch/error"
test ! -e "$scratch/restore/base-stamp"

rm -rf "$scratch/restore"
rm "$SOURCE/SHA256SUMS"
printf '%s\n' "$RESTORE_BASE_BACKUP" > "$SOURCE/_COMPLETE"
bash "$scratch/fetch.sh"
test -s "$scratch/restore/base-stamp"
