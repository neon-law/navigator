#!/usr/bin/env bash
# The release identity can create evidence objects without listing the log bucket.
set -euo pipefail
tier=${1:?staging or production required}
[[ "$tier" == staging || "$tier" == production ]]
[[ "${GITHUB_RUN_ID:?}-${GITHUB_RUN_ATTEMPT:?}" =~ ^[0-9]+-[0-9]+$ ]]
[[ "${LOG_SINK:?}" =~ ^gs://([a-z0-9._-]+)(/.*)?$ ]]
bucket=${BASH_REMATCH[1]}
prefix=${BASH_REMATCH[2]#/}
prefix=${prefix%/}
# Keep any sink subdirectory inside the release identity's ship/ grant.
object="ship/${prefix:+$prefix/}postgres-rollout/$GITHUB_RUN_ID-$GITHUB_RUN_ATTEMPT-$tier.log"
encoded=$(jq -rn --arg object "$object" '$object | @uri')
token=$(gcloud auth print-access-token 2>/dev/null)

# The JSON API's media upload creates exactly one object, with no bucket discovery.
if ! printf 'Authorization: Bearer %s\n' "$token" |
    curl --silent --show-error --fail --output /dev/null --retry 2 \
      --header @- --header 'Content-Type: text/plain; charset=utf-8' \
      --data-binary "@${LOG_FILE:?}" \
      "https://storage.googleapis.com/upload/storage/v1/b/$bucket/o?uploadType=media&name=$encoded&ifGenerationMatch=0"; then
  echo "::error::Could not store private PostgreSQL rollout evidence"
  exit 1
fi
