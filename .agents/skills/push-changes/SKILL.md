---
name: push-changes
description: >-
  Open or resume a Navigator PR, rebase and fix CI through auto-merge, then remove the task's local resources.
---

# Push changes

Use this skill in the Navigator source repository for “push changes” and “/goal push changes”.

1. Use [create-pr](../create-pr/SKILL.md) to sign and push the task branch and open or resume its PR.
2. Follow the [PR loop](../../../docs/agent-workflows.md#follow-a-pr-to-merge) on that PR. Rebase as needed, repair
   failing checks, and verify that GitHub merged it to `main`.
3. [Clean up](../../../docs/agent-workflows.md#finish-a-merged-pr-locally) the task-owned worktree, Docker resources,
   and build output. Verify the removal.

Record the exact PR URL, head, and worktree so a resumed run follows the same PR. Keep a Codex goal active through the
merge and verified cleanup. Report the PR URL, merge commit, and cleanup outcome.
