---
name: push-changes
description: >-
  Open or resume a Navigator PR, rebase and fix CI through auto-merge, then remove the task's local resources.
---

# Push changes

"Push changes", "push this", "ship it", "land it", and "save work" request the same delivery. "Save this", "save it",
and "/goal push changes" start or resume it. For a Project checkout, use its synced push-changes skill to verify
deployment of the exact merge commit and reconcile the checkout. For Navigator's source, use the steps below.

1. Use [create-pr](../create-pr/SKILL.md) to rebase on current `origin/main`, verify the signed change, run the gate,
   and open or resume a ready PR.
2. Follow the [PR loop](../../../docs/agent-workflows.md#follow-a-pr-to-merge). Verify auto-merge is armed or the
   PR has merged. Repair failing checks, follow required checks, and confirm the merge on `main`.
3. [Clean up](../../../docs/agent-workflows.md#finish-a-merged-pr-locally) the task-owned worktree, Docker resources,
   and build output. Verify the removal.

Record the exact PR URL, head, and worktree so a resumed run follows the same PR. Keep a Codex goal active through the
merge and verified cleanup. Report the PR URL, merge commit, and cleanup outcome.
