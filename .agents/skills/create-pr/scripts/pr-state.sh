#!/usr/bin/env bash
set -euo pipefail

if [[ $# != 1 || "$1" != https://*/pull/* ]]; then
    echo "Usage: $0 <pull-request-url>" >&2
    exit 2
fi

gh pr view "$1" \
    --json number,url,baseRefName,headRefName,headRefOid,isCrossRepository,state,isDraft,mergeable,mergeStateStatus,autoMergeRequest,reviewDecision,mergeCommit,statusCheckRollup \
    --jq '
    def failed:
        .state == "FAILURE" or .state == "ERROR"
        or (.status == "COMPLETED" and (.conclusion | IN(
            "ACTION_REQUIRED", "CANCELLED", "FAILURE", "STALE", "STARTUP_FAILURE", "TIMED_OUT"
        )));
    ([(.statusCheckRollup // [])[] | select(failed) |
        {name: (.name // .context), result: (.conclusion // .state), url: (.detailsUrl // .targetUrl)}]) as $failures
    | {
        number, url, baseRefName, headRefName, headRefOid, isCrossRepository,
        state, mergeStateStatus, reviewDecision, mergeCommit: .mergeCommit.oid,
        autoMergeArmed: (.autoMergeRequest != null), failedChecks: $failures,
        next: (
            if .baseRefName != "main" or .isCrossRepository then "hold"
            elif .state == "MERGED" and .mergeCommit.oid != null then "cleanup"
            elif .state != "OPEN" or .isDraft then "hold"
            elif .mergeable == "CONFLICTING" or .mergeStateStatus == "BEHIND" then "rebase"
            elif ($failures | length) > 0 then "inspect-failed-checks"
            else "check-review-and-auto-merge"
            end
        )
    }'
