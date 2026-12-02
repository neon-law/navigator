---
name: push-changes
description: >-
  Run push changes and /goal push changes through review, merge, deployment, and task-owned cleanup.
---

# Push changes

“Push changes” and “/goal push changes” both run through merge, deployment verification, and task-owned cleanup. If a
Codex goal is active, keep it active across CI and review cycles until delivery and cleanup are verified. Record the
exact review URL, branch or change ID, and task worktree so a resumed run follows the same change.

## Select the checkout

- In Navigator's source repository, use [create-pr](../create-pr/SKILL.md) to open or resume the engineering PR.
- In a Project checkout, use the procedure below.
- From the Projects folder, select the named Project or the checkout uniquely identified by the active change.
  If the intended checkout is ambiguous, get the Project code before pushing. Run the procedure from that checkout.

## Deliver a Project change

Follow the **Find the term first** guidance in `AGENTS.md` when naming Project concepts.

Review `jj status`, `jj log`, and `jj diff` in the Project checkout. Initialize an existing Git checkout with `navigator
jj setup` when needed. Fetch current main and rebase the intended change if main advanced. Resolve conflicts, check the
final signature, and run `navigator project gate`. Review every client-visible Matter Page and document Pointer before
delivery. Keep document bytes, private notes, and credentials outside the change.

For each outgoing change by the signed-in author, check for a Billing Annotation. If it is missing, ask the author for
the actual hours in tenths and the work date before pushing. After confirmation, add `Billing-Time: <hours> <YYYY-MM-DD>
<uuid>` as the final trailer on the signed change. Use a fresh UUID for each entry and keep the same UUID on retry.

Run `navigator jj push` from the checkout root. To select a particular change, use `--revision <change-id>`. The command
stages the signed-in author's explicit Billing Annotations for lawyer review and opens or resumes the review request on
the configured forge. Navigator follows the required checks, the merge, and the deployment run for the exact merge
commit. A configured secondary mirror must also synchronize.

If the CLI reports a stale branch, rebase the same change, resolve conflicts, verify its signature, and rerun the gate.
If a check fails, read its logs, fix the cause, and rerun the focused check and gate. Resume `navigator jj push` on the
same change ID. Keep following the review while checks or required review are pending. Preserve the checkout if a
missing deployment, an unsuccessful job, or an unresolved mirror blocks delivery.

After delivery, fetch the updated remote bookmarks. If this run owns a disposable linked worktree, stop its recorded
processes, remove its task-owned runtime and Docker resources, and remove or archive the worktree with its manager.
Check for unrelated work and ignored files you need to preserve first. Keep the ordinary Project checkout.

Report the review URL, merge commit, deployment URL and result, and what cleanup completed.
