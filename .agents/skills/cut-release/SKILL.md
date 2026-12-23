---
name: cut-release
description: >-
  Cut the next Navigator release as a version-bump PR: today's `YY.M.D`, else tomorrow's `YY.M.D-rc.N`. Run the browser
  gate to the end first and carry any repair in the same pull request.
---

# Cut a release

Read [`docs/gitops.md`](../../../docs/gitops.md) and
[`docs/public-contributor-safety.md`](../../../docs/public-contributor-safety.md).

A release is a version-bump PR. Merging it to `main` makes `deploy.yml` build, gate, tag, and publish. A daily `YY.M.D`
rolls through staging to production. A candidate `YY.M.D-rc.N` stays on staging until the next daily release. Verify it
on `www.neonlaw.com`, the single simulation host. Verify production on `www.guiebshook.com` or the relevant consumer
Brand host. The bump commit holds the version, `Cargo.lock`, and action pins. Any repair the browser gate needs rides in
the same pull request as its own commit.

The cut is where KIND gets verified. No nightly run does it: step 3 runs the browser suites on local KIND, and the
bump's `deploy.yml` run proves the full KIND integration suite before it tags. Between releases, push a
`kind-ci/<topic>` branch to verify on demand.

1. **Wait for a green `main`, then branch.** A push to `main` runs no Rust suite, so `main` can be red while its own
   checks pass. A red `main` fails `cargo test (workspace)` on every open PR, the release PR included. Before branching,
   read the newest open PRs' `cargo test (workspace)` results:

   ```bash
   gh pr list --state open --json number,title,headRefName
   gh pr checks <number>
   ```

   When unrelated PRs fail the same test, or an open PR says it repairs `main`, stop the cut. Wait until that fix
   merges, then branch from the `origin/main` that contains it. A browser-gate repair rides in the release PR (step 3).
   A fix for a red `main` lands on its own PR first. Use an isolated worktree from current `origin/main`. Keep the tree
   clean.

2. **Name it.** When the operator names no version, run:

   ```bash
   navigator release default-tag
   ```

   It prints today's UTC `D` while `D` is unpublished. A published `D-rc.*` leaves today's name free. Once `D` is
   published, it prints `D+1-rc.N`. `N` is one past the highest published `D+1-rc.*`. A candidate ranks above every
   earlier release and below its own date. See
   [why](../../../docs/gitops.md#why-a-hotfix-prerelease-ranks-below-its-date). Empty stdout means a tag sits far ahead
   of the calendar: stop and report it. The command prints a tag. It writes no manifest.

3. **Run the browser and axe-core suite on the release tree.** The release PR carries any repair the gate needs next
   to the version bump. Run the whole suite on the tree you will push, from the worktree root:

   ```bash
   cargo run -p hudson -- dev worktree-env up --branch <topic>
   docker run -d --name test-postgres --shm-size=256m -p 127.0.0.1:25432:5432 \
     -e POSTGRES_PASSWORD=synthetic -e POSTGRES_DB=smoke <navigator/postgres image from docs/test-database.md>
   docker exec -i test-postgres psql -U postgres -d smoke -v ON_ERROR_STOP=1 < store/postgres/schema.sql
   set -a; source .devx/env; set +a
   cargo run -p hudson -- dev build-webapp
   cargo run -p neon
   ```

   `worktree-env up` creates this worktree's KIND tier and ports, as in [`kind-local-dev`](../kind-local-dev/SKILL.md).
   The `test-postgres` container is the disposable fixture from
   [`docs/test-database.md`](../../../docs/test-database.md), with the pinned image digest given there. It is separate
   from the KIND database. `build-webapp` stages the WASM bundle that the hydration tests load. It needs `dx` 0.7.10 and
   takes about five minutes cold. Run it before `neon` starts; restart `neon` if it was already running. `neon` is the
   web server the suites drive. Leave it running in its own terminal until it answers on `$PORT`. Then, in a second
   terminal in the same worktree:

   ```bash
   set -a; source .devx/env; set +a
   export NAVIGATOR_TEST_POSTGRES_PORT=25432
   cargo run -p hudson -- dev browser-e2e
   ```

   Do not point `NAVIGATOR_TEST_POSTGRES_PORT` at the KIND database. A missing fixture fails the fixture tests with
   "PostgreSQL is unavailable". A missing or stale `build-webapp` fails the hydration tests with "chart did not
   hydrate". `browser-e2e` fails fast with "web server unreachable" when `neon` is not up. It runs `browser_e2e`,
   `accessibility_e2e`, and `notation_preview_layout` on one store, with `--test-threads=1`, in that order. A harness
   skip fails the gate. `vendor_assets` does not replace this run.

   **Run it to the end.** The bump's `deploy.yml` run repeats the full KIND gate before it tags, so a failure skipped
   here surfaces after the release PR has merged and burns a version. A run that stopped early, ran a subset of tests,
   or passed only the axe-core test is not green. The shared portfolio scenarios in
   `features/src/portfolio_acceptance.rs` are checked against live page text, so a change to a status word, a heading,
   or a fixture shows up only in this run. Finish with the Nextest summary line and require `0 failed`. Quote it in the
   PR body. Without that line, stop and run the suite.

   Fix a red suite in this branch, then re-run the whole suite. Read failures in suite order. The suites share the
   seeded Lawyer and the Firm graph. A test that promotes `lawyer@neonlaw.com`, then restores that role only after its
   assertions, leaves later tests signed in as the wrong person. The avatar check then gets 200 where it requires 404.
   The inbox notes field accepts no text. Treat those later failures as fallout. Leave the shared row alone and re-run.
   Admin-only flows sign in as the seeded Admin, on a Project in that Admin's Firm. The shared Lawyer keeps the role
   `dev grant-lawyer` set. When a shared row must change, restore it on failure and on success.

   Assert the heading the route renders. Under `[data-matter-page-root]`, the instruments title is an `h2`. An
   undeclared page's not-found title is an `h1`. An `h1`-only check fails a correct page.

4. **Commit the repair first, then the version.** Commit any repair as its own signed commit. Write the version after
   the suite is green, so the release commit holds only the version, `Cargo.lock`, and action pins.

5. **Write and verify.**

   ```bash
   navigator release version --tag <version>
   navigator release pins
   navigator release check
   cargo metadata --locked --format-version 1 > /dev/null
   ```

   `release version` writes the manifest, sweeps action pins, refreshes `Cargo.lock`, and commits. `release check`
   reports a new release, not "already released". Every pin names the version. Any failure stops the cut before push.

6. **Open a ready PR** titled `chore(release): <version>` against `main`, with the `automerge` label and the gate
   results. Follow the [merge gate](../../../docs/gitops.md#merge-gate-integrity-checks-with-auto-merge). The diff is
   the version bump, plus any repair from step 3. The body quotes the browser gate's Nextest summary from step 3. After
   it merges, report the PR URL, the version, and the proof. Leave tagging and publishing to `deploy.yml`. Keep
   production coordinates out of the report. Cite Linear as `ENG-1234` only.

## Fleet sweep

Run this only when asked, after the tag is published, with the CLI from that release. Follow the `navigator-fleet-bump`
skill: `navigator sync --bump <version>` opens one pull request per authorized Project repository on its Forgejo, and
that pull request writes the `navigator.yaml` version pin, the `.forgejo/workflows/` files, and the canonical Agent
Skills. A CLI from another version cannot supply that release's skill bytes.

The sweep is done when every authorized repository resolves the tag and its canonical skills pass that release's gate.
