---
name: create-pr
description: >-
  Gate and sign Navigator changes, open or resume a PR, and follow it through auto-merge and local cleanup.
---

# create-pr

Before preparing a public PR, read [`docs/public-contributor-safety.md`](../../../docs/public-contributor-safety.md).
The branch, commits, PR body, capture, and every linked planning surface use only firm-owned or synthetic content.
Client data, legal files, real contact details, and production identifiers never leave Navigator-managed systems.

Read, in order:

- **[docs/agent-workflows.md → Create a PR](../../../docs/agent-workflows.md#create-a-pr)**: the whole flow (survey,
  group into commits with the Conventional Commit type table, run the gate, branch, commit, capture a visual, push, open
  the PR), plus the `gh auth` recipe for an unauthenticated shell.
- **[docs/gitops.md](../../../docs/gitops.md)**: branch → PR → auto-merge. `main` is squash-merge-only.

Rules:

- Use an isolated task worktree. For work that needs local services, use `hudson dev worktree-env up --branch <topic>`.
  For work that only needs source checks, name the branch in the task worktree with Git.
- On a lawyer machine, run [the confidentiality check](../../../docs/public-contributor-safety.md#check-before-sharing)
  before committing, before every push, and before publishing or editing PR text, comments, or attachments. Stop on
  findings or incomplete coverage.
- Run the content gate, then open the PR. Do not re-run the workspace tests, the `features` harness, or coverage here;
  CI runs them. Use the CLI crate when `navigator` is not on `PATH`:

  ```bash
  navigator validate
  ```

  ```bash
  cargo run -p cli --quiet -- validate
  ```

  When RTK is installed, prefix agent-facing `cargo build`, `check`, `clippy`, `test`, and `nextest` with `rtk` to
  collapse repetitive output; failures, warnings, and exit codes stay visible. Keep `cargo fmt`, `navigator validate`,
  `--message-format` consumers, and raw diagnostics on their ordinary commands. Use `rtk git` and `rtk gh` for
  human-facing status, history, diffs, and PR summaries. Keep raw `git` for porcelain, plumbing, revision values,
  rebases, and exact checks; keep raw `gh` for API/JSON, patches, auth tokens, and exact PR body or URL operations.
- When editing a skill embedded in Project scaffolds, run the copied-skill link check and the fresh scaffold gate.

  ```bash
  cargo test -p cli --lib synced_skills_resolve_relative_links_outside_navigator
  cargo test -p cli --test project_repository a_fresh_repository_shell_validates
  ```

- Group by blast radius: one reviewable concern per commit, staging each path explicitly.
- **If the change removes anything, sweep before pushing.** `git grep -n '<removed-name>'` returns no obsolete
  references. Test the surviving behavior. Manifest entries, fixtures, and doc prose hide half-removals; see [[rust]].
- **Link the Linear issue by identifier only.** Put one magic-word trailer in the PR body, `Closes ENG-1234`, so Linear
  links the PR and completes the issue on merge. Keep the identifier out of the PR title, which becomes the squash-merge
  subject. The roadmap stays private: no `linear.app` URL (its path carries the title as a slug); no issue title,
  project, initiative, milestone, or cycle name; and no branch name from Linear's **Copy git branch name**, which
  appends that slug. Name the branch `<initials>/eng-1234-<short-neutral-topic>` yourself. See [Linking a PR to its
  Linear issue](../../../docs/agent-workflows.md#linking-a-pr-to-its-linear-issue), including the one exposure this
  cannot close: Linear's own linkback comment.
- Capture a live walkthrough of any user-visible change into `/tmp/navigator-screenshots/`, look at it yourself, and
  embed it in the PR body via [[pr-image-upload]] (one `curl` to the tenant's `user-attachments` store, authenticated by
  `gh auth token`). Use `curl`, not the `gh-image` extension, which cannot target this host. **Default to a GIF of the
  real interaction** ([[web-preview]] §5); use a still only when nothing moves (no keypress, click, or state
  transition). Videos and animations must record the real running Navigator website; never use AI-generated video,
  motion graphics, mockups, or synthetic animations as product footage.
- For authenticated screenshots, follow the worktree login flow in [[open-admin-server]]: grant lawyer against the
  same store as `web`, then sign in through Rauthy for a real session cookie.
- **Audit the teaching surfaces (advisory).** Before pushing, run [[author-docs]] against what this branch changed.
  Fix confirmed drift or escalate per its routing, updating the surface that owns each changed fact in the same commits.
- **Open or reuse a PR.** Before pushing, follow step 1 of the [delivery loop][delivery]. Open a ready PR against `main`
  if the branch has no open PR. This arms App-owned squash auto-merge. Use draft status for an explicit draft handoff.
- **Follow the PR to merge.** Continue the [delivery loop][delivery] to fix CI and address review feedback. Verify the
  merge to `main`, then [finish local cleanup](../../../docs/agent-workflows.md#finish-a-merged-pr-locally).

[delivery]: ../../../docs/agent-workflows.md#follow-a-pr-to-merge
