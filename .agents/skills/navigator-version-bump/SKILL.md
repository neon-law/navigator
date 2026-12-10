---
name: navigator-version-bump
description: Open release update PRs for a Navigator workspace or land a published release when requested.
---

# Navigator version bump

Run `/navigator-version-bump <release>` from the workspace holding the Project checkouts. Use the workspace named in the
request, or use the configured root. Navigator defaults to `~/Projects`; set `NAVIGATOR_WORKSPACE_ROOT` to use another
directory. An explicit workspace `--dir` overrides the setting. Check the installed CLI's help for each verb.

1. Read the published release notes and verify the exact tag and `navigator --version`. Obtain explicit authorization
   before promoting a release candidate to production.
2. Run `navigator sync --bump <release> --dry-run`. Use `--staging-project <checkout>` if the workspace contains several
   staging checkouts or the synthetic staging checkout lives outside it. Repeat `--exclude <checkout-name>` for
   repositories the operator excludes. The preview reports known host sessions, live repository identity and base refs,
   required branch rules, missing pointer findings, staging archive verification, and existing Archive Receipts. Preview
   reads the macOS Git keychain without invoking the OAuth helper or requesting new receipts.
3. Run the same command without `--dry-run`. An interactive terminal renews required Navigator sessions one host at a
   time before checking Forgejo. In unattended runs, complete the reported site logins first. The command verifies the
   staging archive, lands the staging review, prepares and lands protected fleet reviews, follows exact-commit
   deployment, and reads back mirror refs. A request for drafts uses `--draft` and requires a verified staging review
   for that release.
4. Use the report to address the repositories still held, then run the same command with the same exclusions. The
   private release ledger retains signed heads, reviews, merge commits, deployment runs, and mirror results. Preserve
   operator changes in local checkouts. Review live document pointer findings and their visibility before publishing any
   pointer repair. To advance an existing review after an internal filing, check its pointer delta and create a signed
   commit whose sole parent is the saved review head. Pass its full SHA with `--approve-review-head` after approval.
   Navigator checks the exact live additions and updates the same review by fast-forward. Release preparation uses
   owner-only temporary scratch, and the private ledger preserves the approved rollout scope and review checkpoints.

When the operator requests ongoing issue triage, capture reproducible automation gaps during each run. Search the
configured issue tracker for the same behavior first. File a new gap in the designated intake queue with a synthetic
example and a verifiable outcome. Record the issue ID in the private ledger. Keep matter identifiers and raw logs in the
workspace. Check the title, body, comments, links and attachments for private information and verify the saved issue.

The Gmail MCP connector is the only way agents access the mailbox. Every composed email stays an unsent draft for the
lawyer to send personally.
