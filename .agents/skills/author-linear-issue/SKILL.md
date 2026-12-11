---
name: author-linear-issue
description: Create or correct a Linear issue or project from current repository evidence.
---

# Author Linear issues

Read [`docs/agent-workflows.md`](../../../docs/agent-workflows.md),
[`docs/public-contributor-safety.md`](../../../docs/public-contributor-safety.md), and the governing source first.

- Search for the proposed capability before calling it missing. Read its code, configuration, public API, and tests.
- Put `path:line` evidence in the observed state; name the smallest implementation and covering test.
- Keep current truth in the description and the decision trail in dated comments.
- Use only abstract or synthetic examples. Linear never receives client data, legal files, real contact details, or
  production identifiers.
- Before filing, run `navigator project feedback-check --all-projects` on the exact title and body, including edits.
  It resolves every Project visible through the caller's firm-side participation, including attached Person and Entity
  identifiers, through the site API; the draft stays local. Add `--term` for private names the store does not know.
  Refuse to file when any read or the check fails. Check comments before posting or editing them. Review links and
  attachments under [the confidentiality check](../../../docs/public-contributor-safety.md#check-before-sharing). Show
  the checked text to the lawyer before filing.

Use `triage-projects` for portfolio reconciliation and `implement-issue` for one existing issue that needs code. Use
`triage-issue` only for an explicit plan-only request.
