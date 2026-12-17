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

### ENG-1377 — one standing Forgejo credential per host

`navigator sync --bump` delivers to each Project's Forgejo `origin` only and reuses one standing `navigator-release`
token per Forgejo host. Its preflight reads the account and each organization membership before any work and reports a
missing, revoked or under-scoped token with its fix. See [the navigator-release
token](project-repositories.md#the-navigator-release-token). Residual: each host's lawyer creates and stores the token
once; the first production bump after this release confirms every `forgejo_credentials` row reports `ready`.

## Forgejo credentials and identity

### ENG-1500 — release mirror publishes under a Navigator Owner session

`navigator forgejo release mirror` falls back to the site when Git OAuth cannot read the release organization: an
unscoped Navigator Owner session authorizes `POST /app/api/forgejo/releases/mirror`, and the deployment publishes with
its dedicated release-publisher projection — the projected ten-minute grant — using the same checksum and immutable
upload logic as the runner controller. Publication is idempotent, and a 409 conflict requires an anonymous read-back
byte match. Landed in `8b0b2519` (#1568) with the authorization-boundary, CLI-fallback, and conflict tests
(`a_denied_git_organization_read_uses_the_owner_session`, `an_upload_conflict_requires_matching_anonymous_readback`).
Residual: staging evidence that a release missing from the registry publishes through the Owner door without a 403.

### ENG-1494 — one sign-in for all scoped credentials

`navigator forgejo login` is the trusted cross-host operator exchange: one Navigator sign-in, then the site's `POST
/app/api/forgejo/git-credential` door mints a short-lived, repository-scoped Git credential for each Forgejo origin the
checkout's remotes name — always the caller's own forge account. The CLI stores each credential with a ten-minute
`password_expiry_utc` through `git credential approve`; hosts with a still-valid cached credential are reused without a
mint. The minting identity is a dedicated projection (`operator-git`), never a person's login and never the reserved
administrator seat. Landed with the two-host acceptance test
(`one_exchange_reuses_a_cached_credential_and_mints_the_missing_one`), the terminal-refusal and transient-retry tests,
and the cloud minting client's rotation tests. Residual: staging evidence that an operator signs in once and pushes to
two Forgejo origins without a second browser flow, and that the minted credential fails on the forge after the account's
token is revoked.

### ENG-1493 — separate uploader/verifier identities for Git-bundle archives

The bundle archive uploader holds exactly `storage.objects.create` and the verifier exactly `{objects.get,
objects.list}`; any excess permission refuses, and the bucket keeps locked retention. Landed with the
`archive_iam_refuses_each_excess_permission` test. Residual: live IAM-denial and impersonation verification on the
deployment's bucket.

### ENG-1457 — scoped rules workload identity

Per-Firm projected service-account tokens with distinct audiences, bindings, and identity directories drive Firm rules
validation; the projection is validated at every read. Landed in `4838c75b` (#1390). Residual: deployment evidence —
staging shows a Firm's rules workload presenting its projected token and the forge accepting it.

### ENG-1439 — per-job OIDC token exchange in CI

CI seed, document, and e2e tokens mint through Forgejo's and GitHub's separate OIDC doors, each retry issuing a fresh
token because Forgejo can return identical JWTs within a second and the server refuses spent tokens. Landed in
`efac2a66` (#1395) and `4ccbf6ad`. Residual: live evidence from a real CI run on both forges.
