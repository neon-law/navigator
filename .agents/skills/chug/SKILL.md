---
name: chug
description: Triage Linear, ship five ready issues in one pull request, close them in Linear after merge, and re-triage.
---

# Chug

Keep the run active while authorized work can advance. When a prerequisite fails, record the failure and who can resolve
it, attempt recovery, and continue independent work. A confidentiality failure blocks commits and external writes that
require the check. Continue read-only Linear triage, GitHub and worktree inventory, source verification, and permitted
local work while restoring access. Ask for any required user action while that work continues. Recheck the blocker when
access changes and resume from the saved state. If the user requests read-only Linear access, skip all Linear writes,
including reconciliation notes and the audit report.

1. **Inventory.** Fetch `origin/main`. Record every open PR, drafts and other bases included, with its changed paths
   and linked issues, and every active worktree with its branch.
2. **Triage.** Follow [triage-projects](../triage-projects/SKILL.md) for `LAW` and Engineering, in its order. Linear
   trails `main`, so judge each candidate from its latest comment, `git log origin/main --grep=<ID>`, and the current
   source. Record one verdict per issue: ready, shipped, partly shipped with the remaining scope, or blocked with the
   decision and its owner.
3. **Select.** Take five ready issues whose paths miss every open PR and active worktree.
4. **Implement.** Give each issue a subagent in its own worktree from `origin/main`, three at a time; this skill
   authorizes the delegation. Each follows [implement-issue](../implement-issue/SKILL.md) and returns its verdict or one
   signed commit with test evidence, ending `Closes <ID>` when it meets every acceptance criterion and `Refs <ID>`
   otherwise. Replace a shipped or blocked issue with the next ready one until five commits pass or the queue runs dry.
5. **Publish.** Cherry-pick the commits, signed, onto one branch. On a lawyer machine, run the
   [confidentiality check](../../../docs/public-contributor-safety.md#check-before-sharing) against each Firm host and
   `navigator validate`, then open one PR with [create-pr](../create-pr/SKILL.md) that carries every trailer.
6. **Merge.** Follow the [PR merge loop](../../../docs/agent-workflows.md#follow-a-pr-to-merge) until the merge commit
   is on `main`. Fix each failure on the same PR.
7. **Update Linear.** After the merge, read each linked issue's latest comment, then:
   - `Closes`: comment the merge commit; mark it complete when its acceptance criteria hold on `main`.
   - `Refs`: comment the merge commit and the scope that remains.
   - Other triaged issues: mark shipped ones complete with the commit that shipped them; comment the decision and
     owner on blocked ones.

   Read each issue back to verify its state.
8. **Re-triage.** Rerun steps 1–3 against the new `main` and report the next five ready issues.
9. **Clean up.** [Remove](../../../docs/agent-workflows.md#finish-a-merged-pr-locally) task-owned worktrees and
   runtimes after delivery. When the ready queue is exhausted, finish any work already in progress and follow open PRs
   through merge. End after delivery and re-triage, at the user's request, or when every remaining step depends on an
   external blocker. If work remains, save the coverage, prerequisites, and next action with
   [working-notes](../working-notes/SKILL.md). Report the PR, merge commit, each issue's state, and remaining blockers.

Keep roadmap and client details in Linear and the chat. Roll out through the deployment workflow.
