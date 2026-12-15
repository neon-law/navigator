#!/usr/bin/env bash
# The release identity can create evidence objects without listing the log bucket.
set -euo pipefail
kind=${1:?evidence kind required}
name=${2:?object name required}
content_type=${3:?content type required}
[[ "$kind" =~ ^[a-z0-9-]+$ && "$name" =~ ^[a-z0-9][a-z0-9.-]+$ ]]
[[ "${LOG_SINK:?}" =~ ^gs://([a-z0-9._-]+)(/.*)?$ ]]
bucket=${BASH_REMATCH[1]}
prefix=${BASH_REMATCH[2]#/}
prefix=${prefix%/}
# Keep any sink subdirectory inside the release identity's ship/ grant.
object="ship/${prefix:+$prefix/}$kind/$name"
encoded=$(jq -rn --arg object "$object" '$object | @uri')
token=$(gcloud auth print-access-token 2>/dev/null) || {
  echo '::error::Could not authenticate for private evidence upload'
  exit 1
}

# The JSON API's media upload creates exactly one object, with no bucket discovery.
if ! printf 'Authorization: Bearer %s\n' "$token" |
    curl --silent --fail --output /dev/null --retry 2 \
      --header @- --header "Content-Type: $content_type" \
      --data-binary "@${LOG_FILE:?}" \
      "https://storage.googleapis.com/upload/storage/v1/b/$bucket/o?uploadType=media&name=$encoded&ifGenerationMatch=0"; then
  echo "::error::Could not store private run evidence"
  exit 1
fi
