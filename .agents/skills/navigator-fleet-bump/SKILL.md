---
name: navigator-fleet-bump
description: >-
  Land a published Navigator release across every Project checkout in a lawyer workspace. Use when the lawyer asks to
  bump, roll out, or land a release on the whole fleet. A single workspace uses `navigator-version-bump`.
---

# Navigator fleet bump

Run from the workspace root, the folder that holds the Project checkouts.

1. **Sign in first, one host at a time.** Collect the distinct `project.host` values from each checkout's
   `navigator.yaml`. For each host, run `navigator site whoami --host <host>`. When it reports an expired or missing
   session, run `navigator site login --host <host>` and wait for the callback before opening the next sign-in.

   ```sh
   for f in */navigator.yaml; do awk '/^[ ]*host:/{print $2; exit}' "$f"; done | sort -u
   ```

2. **Verify the release.** Read the release post and its notes. Confirm `navigator --version` prints the exact target
   release before generating or synchronizing release-owned files.
3. **Preview, then run.** Repeat without `--dry-run` once the scope is correct.

   ```sh
   navigator sync --bump <release> --dir "$PWD" --dry-run
   ```

   Add `--staging-project <checkout>` when there are several staging checkouts. Use `--exclude <checkout>` for an
   approved exclusion or a verified duplicate whose canonical checkout is included. Use `--draft` only when requested.
   Get the lawyer's approval before using a release candidate in production.
4. **Resume with the same arguments** until the required reviews merge, the merge commits deploy, and the configured
   mirrors match. Record blockers in the private release handoff. Keep matter contents and document pointers intact
   during the bump and bring any required record repairs to the lawyer.

Use the Gmail MCP connector for all Gmail mailbox access. Every composed email remains an unsent draft for the lawyer.
