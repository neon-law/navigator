---
name: navigator-version-bump
description: Open release update PRs for a Navigator workspace or land a published release when requested.
---

# Navigator version bump

1. Identify the requested scope and the authoritative remote. Verify the published tag and check that `navigator
   --version` matches it. Sign in to only the Navigator hosts in scope.
2. Start one Project on its current authoritative main in an isolated checkout. Update the manifest pin and run
   `navigator project repository sync-skills --dir .`. Set `NAVIGATOR_FORGE_BACKEND=forgejo` for a Forgejo-primary
   Project. Align any retained workflow pins with the manifest and run `navigator format --dir .`. When a Firm binding
   is missing, read the live Project and declare the verified Firm and Brand together. Preserve document pointers and
   visibility.
3. Run `CI=true navigator project gate --ci --offline` for source validation and `navigator project gate --check` for
   live documents. Run `navigator project repository push --dry-run --title "<title>"`. A dry run can print a valid plan
   and exit nonzero. On Forgejo, confirm the exact release archive and checksum are available. Run the push without
   `--dry-run` after the checks pass. Verify the signed head, required check, protected squash merge, and deployment on
   the exact merge commit.
4. For a fleet request, use the fleet-bump skill for the preview and delivery. Always set `--dir` to the approved
   workspace. `--staging-project` selects the canary for that rollout. For a staging-only request, use the single
   Project workflow above.

An unreadable organization runner queue can mean the operator credential lacks queue access. Check the standing
controller or the Project’s own Actions run before diagnosing a runner failure. Keep the repository’s branch protection
in effect.

For a saved fleet review held by a document repair, follow the release ledger. After the lawyer approves a pointer-only
advance, create a signed commit whose sole parent is the saved review head and pass its full SHA as
`--approve-review-head`. Navigator verifies the live additions before moving the same review forward.

When the operator requests ongoing issue triage, capture reproducible automation gaps during each run. Search the
configured issue tracker for the same behavior first. File a new gap in the designated intake queue with a synthetic
example and a verifiable outcome. Record the issue ID in the private ledger. Keep matter identifiers and raw logs in the
workspace. Check the title, body, comments, links and attachments for private information and verify the saved issue.

The Gmail MCP connector is the only way agents access the mailbox. Every composed email stays an unsent draft for the
lawyer to send personally.
