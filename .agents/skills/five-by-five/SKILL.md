---
name: five-by-five
description: >-
  Run /five-by-five for Navigator. Plan or deliver five pull requests with two to five ready Linear issues per PR and
  one subagent and isolated worktree per batch.
---

# Navigator five by five

Use this skill in the Navigator source repository. A plan-only request ends after presenting the five batches. An
execution request, including `/five-by-five`, authorizes subagent implementation and the normal Navigator PR and merge
workflow. A full run merges five PRs and completes 10 to 25 ready issues, two to five per PR.

## Reconcile and select

1. Check active Codex chats, open PRs across all bases, and linked worktrees before claiming work. Refresh
   `origin/main`. Verify earlier batch merges and clean finished resources owned by the earlier batches using
   [push-changes](../push-changes/SKILL.md). Preserve active, dirty, unrelated, and primary checkouts.
2. Use [triage-projects](../triage-projects/SKILL.md) to rank LAW and Engineering issues. Ready LAW work takes
   precedence over ENG work of equal priority. Check issue descriptions, comments, dependencies, merged PRs, and current
   source. Distinguish code changes from rollout, live verification, and decisions in the acceptance criteria.
3. Propose five batches with two to five exact issue IDs each, in implementation order. Reserve paths per batch. Exclude
   work covered by open PRs or active checkouts. When registrations or shared files require coordination, assign
   disjoint hunks or sequence the batches. Report any shortfall in ready work.
4. Share the ordered lists and material overlaps. Refresh main and the PR inventory before dispatch and publication.
   Replace any shipped, duplicate, blocked, or newly overlapping issue with a verified ready issue when one is
   available. Keep a private record of assignments, substitutions, worktrees, PR heads, test results, and blockers.

## Implement and merge

5. Assign one subagent and one worktree from refreshed `origin/main` to each batch. Run in waves within the available
   concurrency limit. Each child follows [implement-issue](../implement-issue/SKILL.md) and writes one signed commit per
   completed issue. Before publication, verify that the PR fulfills at least two assigned issues. If fewer qualify, find
   ready replacements or hold the batch and report the shortfall. Use [create-pr](../create-pr/SKILL.md) for one PR per
   qualifying batch. On a lawyer machine, apply the [confidentiality
   check](../../../docs/public-contributor-safety.md#check-before-sharing), run the repository gate, verify affected
   entry points, and run the browser gate for UI changes. Use synthetic fixtures. Add `Closes` for issues the PR
   fulfills and `Refs` for partial work. Count only fulfilled issues toward the minimum of two.
6. Follow each PR with [push-changes](../push-changes/SKILL.md) until GitHub reports it merged. Fix failed checks
   and reviews on the current PR head and use App-owned merge. Fetch `origin/main` and verify each squash commit is an
   ancestor. Read back the linked Linear issues and verify their state against the acceptance criteria.
7. Remove finished batch-owned worktrees, caches, and fixtures. Archive Codex-managed worktrees through Codex and
   use Git removal for clean task-owned alternatives. Preserve resumable work when merging is blocked. Deployments and
   live provider actions require their own authorization.

Report each batch's final issue IDs, PR, and verified merge commit, along with the total that met acceptance, observed
Linear states, remaining blockers, and cleanup. Keep the roadmap and client details private.
