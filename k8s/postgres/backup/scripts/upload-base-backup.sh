#!/bin/bash
# Upload the base backup, then write `_COMPLETE` last: a restore only trusts a
# backup whose marker exists.
set -euo pipefail
stamp="$(cat /backup/stamp)"
destination="gs://${BACKUP_BUCKET}/${POD_NAMESPACE}/${POSTGRES_ARCHIVE}/base/${stamp}"
manifest=$(mktemp)
trap 'rm -f -- "$manifest"' EXIT
cd /backup/base
sha256sum -- * > "$manifest"
manifest_hash=$(sha256sum "$manifest")
gcloud storage cp --recursive --quiet --if-generation-match=0 ./* "$destination/"
gcloud storage cp --quiet --if-generation-match=0 "$manifest" "$destination/SHA256SUMS"
printf '%s\nsha256:%s\n' "$stamp" "${manifest_hash%% *}" | gcloud storage cp --quiet --if-generation-match=0 - "$destination/_COMPLETE"
echo "base backup ${stamp} uploaded"
