---
name: chug
description: >-
  Triage the Linear portfolio and automatically select 1-5 ready issues to implement, one subagent per issue, up to
  three concurrently. Use for /chug or an explicit request for this batch issue workflow.
---

# Chug

Start with GitHub. List every open PR in each in-scope repository, including drafts and PRs targeting a branch other
than main. Record each PR URL, linked issue identifiers, and changed paths. Check issue links, titles, bodies, and head
branches for work already underway. Compare the actual scope when a PR has no issue link. If the inventory is
incomplete, restore access before selecting work.

Run [triage-projects](../triage-projects/SKILL.md), then go straight to implementation. Default to automatically
selecting 1-5 ready issues from triage — as many as the evidence-backed ready queue supports, capped at five — and at
most three concurrent issue subagents. Honor the requested issue count and PR grouping. For a single batch PR, keep one
commit per issue and have the parent integrate the verified commits into the batch branch. Invocation authorizes
delegating these issue implementations. Keep the parent available to coordinate and report progress.

Before dispatch, verify GitHub access and the prerequisites for the [confidentiality
check](../../../docs/public-contributor-safety.md#check-before-sharing). Select the deployment with `--host` if needed
and confirm the local review model is available. Continue read-only triage while restoring access.

1. Refresh `origin/main`, inspect both LAW and Engineering portfolios, and reconcile candidates against shipped code,
   merged PRs, open PR paths, and active worktrees. Follow triage-projects' ranking and evidence requirements. Record
   the acceptance evidence, remaining checks, and audit coverage. Propose tracker corrections during a batch. For a
   reconciliation-only request, apply verified corrections using triage-projects and read back each change.
2. Select independent, ready issues. Reserve each issue's exact paths before dispatch. Defer overlapping paths and
   dependencies until preceding work lands. Exclude issues covered by open PRs and defer candidates whose changed paths
   intersect an open PR or active worktree. Keep a private session ledger of identifiers, verdicts, path reservations,
   agent/worktree assignments, PR URLs, validation, and blockers.
3. Give each issue its own subagent and isolated managed worktree from the current `origin/main`. Use the app's worktree
   tool when available. Otherwise use `git worktree add` at the configured worktree path and attach the checkout to the
   chat. Each child works only in its assigned checkout and follows [implement-issue](../implement-issue/SKILL.md) and
   [create-pr](../create-pr/SKILL.md), including TDD, specialized skills, signed commits, content gates, UI verification
   when applicable. With separate PRs, each child opens its own PR with a bare issue trailer. With one batch PR, each
   child hands back its signed commit and test evidence. The parent runs the publication gates on the integrated branch
   and opens one PR with one bare issue trailer per completed issue. Never let children change the shared parent
   checkout or reuse another issue's agent for a different issue.
4. Monitor results, inspect their evidence, and follow required PR-head CI. Fix failures through the owning issue
   agent. An issue counts toward the target when its implementation is complete, its PR is open or merged, and required
   CI passes. Already-shipped, duplicate, blocked, or skipped issues do not count; select replacements from the
   remaining ready queue. Release reservations only when concurrent work is safe.
5. Refresh main and the open PR inventory before every dispatch and compare the actual outgoing paths and issue scope
   against that inventory again before opening or updating a PR. Defer new conflicts and select replacements. Continue
   until the target is met, the ready queue is exhausted, or an external blocker prevents progress. Report partial
   completion honestly; never fabricate work to reach the count or bypass an unresolved scope decision. Respect the
   repository's automatic merge policy and leave deployment to its dedicated workflow.
6. Clean up each task's owned runtime resources, then archive its managed worktree when the issue is done. At batch
   completion or an explicit stop, archive all remaining worktrees created by this batch. Before archiving, preserve
   unfinished work using [working-notes](../working-notes/SKILL.md) and copy needed ignored notes or artifacts into the
   parent checkout's private, git-ignored notes. Use the app's recoverable archive tool when available. Otherwise retain
   the checkout and report its path. Leave unrelated and current worktrees alone. Report completed/target counts,
   issue-to-PR links, test and CI evidence, cleanup, and blockers. Keep roadmap details and client information out of
   public Git and PR surfaces.

The parent coordinates issue work; it does not create sidebar chats or scheduled automations unless requested.
