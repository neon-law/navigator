# Release notes

Residual-evidence notes for shipped work. Each entry names the commits that landed a fix and the live or staging
evidence a human still needs to gather before the underlying issue closes. These notes do not replace the Linear issues;
they record what is already on `main` so no one re-implements landed behavior.

## Fleet bump flow

### ENG-1412 — `navigator sync --bump` is one command

The fleet bump pipeline is one command: `navigator sync --bump` scans the workspace, renews sessions, verifies staging
delivery, opens and lands protected reviews, and records receipts. The implementation landed through `efac2a66` (#1395),
`2bec5825` (#1404), and `1d7c37ba` (#1419). Residual: interruption evidence from a real fleet run — an operator stops a
live bump mid-rollout, reruns the same command, and confirms the ledger resumes each repository from its saved receipt
instead of re-proposing reviews.

### ENG-1414 — preflight sign-in to every host

Fleet bump preflights sign-in to every host before the rollout opens: site sessions and Forgejo Git credentials are
checked per host, and a non-interactive run reports `ready: false` with the login command each host needs instead of
failing mid-fleet. The preflight landed in `1d7c37ba` (#1419). Residual: deployment-verification evidence from a staging
fleet run showing every host authenticated before the first delivery.

### ENG-1489 — private scratch directories survive interruption and resume

Fleet bump works in private scratch. The run-time scratch is a mode-0700 temporary directory owned by the ledger
(`Ledger::start_scratch`, `cli/src/projects/release_review/ledger.rs:47-56`, prefix `navigator-fleet-`), and the durable
checkpoint lives at `~/.navigator-release-reviews/<tag>/` with a lock file and the bound rollout scope. The issue text
names a `.fleet-<release>.local` path; no such path exists in the code — this note is the correction. Local interruption
and scratch tests passed during LVS. Residual: live-interruption evidence — an operator kills a bump mid-run, confirms
the tempdir is reclaimed and the scope survives, and reruns to a clean resume.

### ENG-1496 — bare `ci` and `ci / ci` both satisfy branch protection

Release branch-protection verification accepts the shared gate's check-run context in both shapes: a Project repository
whose `ci.yml` is a thin caller of the reusable gate workflow posts `ci / ci`, and verification accepts either that
context or bare `ci`. Fixed in `688bb500` (#1559) with the
`verify_protection_accepts_the_gate_context_and_holds_on_missing_rules` test. Residual: none identified — this issue is
a candidate for immediate close once the fleet's live staging run confirms both repository shapes.

### ENG-1418 — Forgejo main fast-forward and the closed-Project bump path

When the Forgejo mirror cannot fast-forward after a release lands, the bump warns and continues instead of failing, and
the mirror warning surfaces in the fleet row; mirror parity is verified before a push proceeds. The mirror-warning
behavior and its tests landed in `04e3786d` (#1494), with live parity reporting from `6bbeaa39` (#1221). Residual: live
fleet readback — the LAW-490 row must show the mirror warning on an operator-visible readback after a production
rollout.
