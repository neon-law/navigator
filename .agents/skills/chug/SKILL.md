---
name: chug
description: Triage Linear, implement five ready issues in one pull request, and follow it through merge and cleanup.
---

# Chug

1. List every open PR in scope, including drafts and other bases. Record URLs, issue links, and changed paths. Compare
   titles, bodies, branches, and diffs for unlinked PRs. Restore GitHub access before selection.
2. Follow [triage-projects](../triage-projects/SKILL.md) for LAW and Engineering. Refresh `origin/main`. Check shipped
   code, merged PRs, open PRs, and active worktrees. Record acceptance evidence, remaining checks, and audit coverage.
   Propose tracker corrections during implementation. Apply and verify supported corrections in a reconciliation-only
   run. Verify the [confidentiality check](../../../docs/public-contributor-safety.md#check-before-sharing) and its
   local review model before dispatch. Use `--host` to select the Firm session. Continue read-only triage while
   restoring access.
3. Select exactly five independent, ready issues in triage order. Reserve exact paths. Defer dependencies and overlap
   with active worktrees or open PRs. Log issue verdicts, paths, worktrees, PRs, checks, and blockers privately.
4. Give each issue its own subagent and isolated worktree from current `origin/main`. This skill authorizes delegation.
   Run up to three issue agents at once. Attach each worktree to the chat. Assign one issue and checkout per agent.
   Agents follow the implementation and verification steps in [implement-issue](../implement-issue/SKILL.md) and hand
   the parent one signed commit per issue with its test evidence. The parent integrates all five commits, follows
   [create-pr](../create-pr/SKILL.md), and opens one pull request linking all five issues.
5. Refresh main and the open PR inventory before each dispatch and publication. Compare actual outgoing scope and paths.
   Select ready replacements for already-shipped, duplicate, blocked, skipped, or newly overlapping work. Continue until
   all five changes pass their gates, the ready queue is exhausted, or an external blocker prevents progress. Open the
   pull request only when all five changes can ship together. Preserve verified work locally and report the shortfall
   when fewer than five issues can ship.
6. Follow the [PR merge loop](../../../docs/agent-workflows.md#follow-a-pr-to-merge). Verify required checks on the PR
   head, fix failures with the issue agent, and confirm the merge on main. Read back every linked issue in Linear. If it
   remains open and meets its acceptance criteria, mark it complete and verify the state. Count an issue once the merge,
   required checks, and Linear completion are verified. Release path reservations when the work is safe to share.
7. After delivery, [remove and verify](../../../docs/agent-workflows.md#finish-a-merged-pr-locally) task-owned runtimes
   and worktrees. At an explicit stop, use [working-notes](../working-notes/SKILL.md) and retain needed ignored files in
   the parent’s private notes before archiving. Keep unrelated worktrees intact. Report the completed count, PR and
   issue links, checks, cleanup, and blockers. Keep roadmap and client details private.

Coordinate in the current chat. Create chats or automations only on request. Use the deployment workflow for rollout.
