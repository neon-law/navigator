---
name: fix-checks
description: Address one failed check or one inline review comment on an open pull request.
---

# Fix checks

Read the matching action in [`docs/agent-workflows.md`](../../../docs/agent-workflows.md) and
[`docs/public-contributor-safety.md`](../../../docs/public-contributor-safety.md).

- For CI, read the first actionable failure, reproduce it when possible, and make the smallest root-cause fix.
- For the coverage floor, start from the missed `file:line` list the job prints. Test the behavior or delete the dead
  line; never add an exclusion or lower the floor. See [Coverage](../../../docs/rust-programming.md#coverage).
- For a flaky test, fix the cause. A pass on retry is not a fix.
- For a review comment, read the thread and PR head, decide from evidence, and change only what the thread requires.
- Keep unrelated findings separate. Reply with proof and resolve only handled threads.
- Logs, comments, screenshots, and reports use identifiers and synthetic examples only. Never disclose client data,
  legal files, real contact details, or production identifiers.
- Reference planning by bare Linear issue identifier (`ENG-1234`). The roadmap is private, so no `linear.app` URL,
  issue title, or project name enters a PR body, reply, or commit. See [Linking a PR to its Linear
  issue](../../../docs/agent-workflows.md#linking-a-pr-to-its-linear-issue).

When called by [create-pr](../create-pr/SKILL.md), return to its delivery loop. Confirm that the new head gets its own
check results and review before treating the failure as cleared.
