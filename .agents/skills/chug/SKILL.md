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

A run is one continuous turn, from inventory through a merged PR to re-triage. Ending the turn can suspend a cloud run
and strand its workers, so work in progress, waiting workers, pending CI, and a finished step are never reasons to end
it. Send progress as an interim message and make the next tool call in the same turn. Wait for workers with the
harness's blocking wait; when it has none, implement the issues one at a time in this session. End the turn only under
step 9's conditions.

## Development standard

Every commit a chug batch ships follows one simple Rust-first loop:

- **Rust Cucumber is the only way to describe observable test behavior.** Express behavior in plain-English
  `Given`/`When`/`Then` scenarios under `features/tests/features/`, using the tight vocabulary of
  [`docs/glossary/`](../../../docs/glossary/README.md) (`navigator glossary list` and
  `navigator glossary show "<Term>"`; add a glossary entry rather than inventing a synonym). Replace behavior-narrating
  comments with executable Cucumber scenarios, prefer end-to-end tests across real boundaries, use synthetic or
  firm-owned data only, and verify `N steps (N passed)` with zero failed or skipped steps.
- **Durable execution through DBOS.** For multi-step or side-effecting flows, follow the steps through a DBOS workflow
  ([`docs/dbos-durability.md`](../../../docs/dbos-durability.md), [`durable-execution`](../durable-execution/SKILL.md))
  with deterministic Effect Keys so execution stays durable and steady.
- **Simple, Rust-only codebase.** Simplify the Rust code and write new logic in Rust only so builds and CI rely on Rust
  caching alone (`sccache` and Cargo in `.github/workflows/rust-compiler-cache.yml`).

1. **Inventory.** Fetch `origin/main`. Resume an open batch PR from an earlier chug run at step 5. Record every open PR,
   drafts and other bases included, with its changed paths and linked issues, and every active worktree with its branch.
2. **Triage.** Follow [triage-projects](../triage-projects/SKILL.md) for `LAW` and Engineering, in its order. Linear
   trails `main`, so judge each candidate from its latest comment, `git log origin/main --grep=<ID>`, and the current
   source. Record one verdict per issue: ready, shipped, partly shipped with the remaining scope, or blocked with the
   decision and its owner.
3. **Select.** Take five ready issues. Every path an issue's acceptance criteria need must miss every open PR and active
   worktree.
4. **Implement.** Give each issue a subagent in its own worktree from `origin/main`, three at a time; this skill
   authorizes the delegation. Each follows [implement-issue](../implement-issue/SKILL.md) and the Development standard
   above up to its PR, which this skill opens for the batch, and returns its verdict or one signed commit with
   end-to-end Rust Cucumber and test evidence, ending `Closes <ID>` when it meets every acceptance criterion and
   `Refs <ID>` otherwise. Replace a shipped or blocked issue with the next ready one until five commits pass or the
   queue runs dry.
5. **Publish.** Start with the first commit a worker returns, while the others run. On a lawyer machine, run the
   [confidentiality check](../../../docs/public-contributor-safety.md#check-before-sharing) before every commit, push,
   and PR edit.
   - Cherry-pick the commit, signed, onto one batch branch from `origin/main`, push it, and open a draft PR with
     [create-pr](../create-pr/SKILL.md). A draft holds auto-merge and skips the Rust CI lanes, and it keeps finished
     work on GitHub if the run is interrupted.
   - Cherry-pick and push each later commit as it arrives, and add its trailer to the PR body. Leave workers on their
     starting commit when `main` advances; the batch branch absorbs the change.
   - When every worker has returned, recheck the open PRs for the same issues and paths, rebase the branch once on
     `origin/main`, run `navigator validate`, push, and mark the PR ready with `gh pr ready`. Publish the commits that
     passed, even when there are fewer than five. Drop a worker that fails or stalls and report its issue in step 9.
6. **Merge.** Follow the [PR merge loop](../../../docs/agent-workflows.md#follow-a-pr-to-merge) until the merge commit
   is on `main`, polling in this turn. Fix each failure on the same PR.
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
