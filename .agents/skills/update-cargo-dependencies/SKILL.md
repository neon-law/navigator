---
name: update-cargo-dependencies
description: >-
  Run Navigator's recurring Cargo dependency maintenance, refresh every tracked Cargo lockfile, and triage Cargo
  Dependabot updates and failing checks.
---

# Update Cargo dependencies

Navigator's [Dependabot configuration](../../../.github/dependabot.yml) checks the workspace and standalone DBOS smoke
crate daily. Use its existing PRs for dependency requirement bumps.

Follow the [Rust dependency rules](../../../docs/rust-programming.md#dependencies-and-assets).

1. Start from current `origin/main` in an isolated worktree. Review open Cargo dependency PRs and their checks. Reuse
   overlapping PRs and follow [fix-checks](../fix-checks/SKILL.md) for a failed check within the task scope.
2. Use `git ls-files '*Cargo.lock'` to inventory tracked lockfiles. Run `cargo update --manifest-path <manifest>` once
   per independent lockfile, using its corresponding `Cargo.toml`. This refreshes direct and transitive resolutions
   allowed by the current requirements. Report when there is no new lockfile diff after accounting for open PRs.
3. Review `Cargo.lock` diffs for unexpected sources, removals, and resolver changes. Check each updated dependency
   graph with its pinned toolchain. Changing a manifest requirement needs explicit review. Take major upgrades to
   [council](../council/SKILL.md) and handle each in its own PR.
4. Run `cargo check --workspace --all-targets --locked` at the root. Run
   `cargo check --locked --manifest-path images/postgres/tests/dbos/Cargo.toml` for the standalone graph. Run focused
   tests for affected integrations, including the PostgreSQL smoke test when DBOS changes. Re-run the relevant checks
   after splitting out an incompatible update. Report each deferred dependency, its available version, and its blocker.
5. When the run requests a PR, use [create-pr](../create-pr/SKILL.md) and include the lockfiles checked, actual version
   changes, relevant Dependabot PRs, and verification results.
