#!/usr/bin/env bash
# The release identity can create evidence objects without listing the log bucket.
set -euo pipefail
tier=${1:?staging or production required}
[[ "$tier" == staging || "$tier" == production ]]
[[ "${GITHUB_RUN_ID:?}-${GITHUB_RUN_ATTEMPT:?}" =~ ^[0-9]+-[0-9]+$ ]]
exec bash "$(dirname "$0")/publish-private-ship-evidence.sh" \
  postgres-rollout "$GITHUB_RUN_ID-$GITHUB_RUN_ATTEMPT-$tier.log" 'text/plain; charset=utf-8'
