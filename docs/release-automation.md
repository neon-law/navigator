# Release automation

The release path uses two workflows. `release-cut.yml` opens a version-only pull request; `release-deploy.yml` rolls
published tags through the configured staging and production deployments. This runbook describes each workflow, its
required identities and settings, and how to enable it.

Read [`gitops.md`](gitops.md) first. `deploy.yml` proves the workspace, cuts the tag, and publishes every image and
archive; the workflows here come before and after it. `cli/tests/release_cut_workflow.rs`,
`cli/tests/release_deploy_workflow.rs`, and `cli/tests/deploy_workflow.rs` read the checked-in workflow files, so every
structural claim below is also a test. If this document and a workflow disagree, the workflow and its tests win.

## What `release-cut.yml` does

The 09:00 UTC schedule prepares a version bump, updates `Cargo.lock`, and sweeps action pins with `ops cut-release`. The
cut job mints a repository-scoped GitHub App token after preparing the commit. It uses that token to push the branch and
open the PR so required CI starts unattended. The writer token has Contents, Pull requests, and Workflows write access
because the pin sweep can update workflow files.

The merge job checks that the PR touches only `Cargo.toml`, `Cargo.lock`, or workflow/action pin files before waiting on
required CI. Its separate App token has Contents and Pull requests write access. The merge pushes to `main` and
`deploy.yml` publishes the release.

The release PR follows the same merge policy as every other PR. `production` requires the `ci` check, linear history,
resolved threads, and squash-only merging, but no approving review.

The scheduled cut runs on `main` in `neon-law/navigator`. Pause it by disabling the workflow in GitHub Actions.

## What `release-deploy.yml` does

After image and CLI/LSP publishing succeeds, the final job dispatches `release-deploy.yml`.

```bash
gh release download <tag> --pattern navigator-image-digests.json --dir /tmp
gh workflow run release-deploy.yml --ref main -f tag=<tag> \
  -f image-digests="$(cat /tmp/navigator-image-digests.json)"
```

with a token holding only `actions: write`. The dispatch runs on `main`, so the workflow file and the `slack-progress`
action come from `main`. No row comes from a checkout: each ship reads the row's published record from its own project.

`release-deploy.yml` then runs these jobs:

| Job | What it does |
| --- | --- |
| `preflight` | Reads back the gate below, verifies the Release exists, and reads whether it is a prerelease |
| `dedup` | Skips a standard roll when the tag is already the last successful production deployment |
| `resolve-rollback` | On `rollback: true`, confirms the tag is a recorded successful production deployment |
| `ship-staging` | Full `ops ship` onto the configured staging deployment, then the health checks |
| `hold-production` | Reports that a prerelease or a staging-only dispatch was held at staging |
| `ship-production` | Stable tags ship to configured production, then run health checks |
| `notify` | Posts the staging and production outcome |

Each ship job records a GitHub Deployment, installs the signed CLI image by digest and checks `navigator --version`
reports the release tag, and runs:

```bash
hudson ops ship --deployment <row> --project-id <project> --tag <tag> --image-digests /tmp/image-digests.json
--assert-signing-iam --quiet --log-sink <sink>
```

The runner checks out no deployment tree. `--project-id` reads the row's published record — the only source of a row,
created with `hudson ops deployments init` or `import` and edited with `set` / `unset` (see
[`manual-roll.md`](manual-roll.md#the-published-record-is-the-row)) — from the `STAGING_GCP_PROJECT_ID` or
`PRODUCTION_GCP_PROJECT_ID` environment secret. A row edit takes effect on the next ship with no merge to `main`. `ops
ship` writes the GKE credentials and a short-lived registry login for `cosign` to its own scratch directory, so neither
depends on the runner's or an operator's shell. The brand-readiness check reads the same record. A tag whose CLI
predates their `--project-id` flag skips them with a warning; a tag older than `ops ship --project-id` (26.10.20) must
be rolled by hand.

Both ship jobs use quiet logging with each protected environment’s configured sink, keeping full transcripts private.

The CI identity receives `roles/storage.objectCreator` on this deployment's log bucket, scoped to the `ship/` prefix.

It has no read, list, overwrite, or delete access.

Each deployment uses a separate private bucket because transcripts can contain production pod logs.

See `glossary show "Ship Transcript"` for details.

Operators retrieve a run using their own credentials:

```sh
hudson ops logs --deployment <row> --run <run-id>-<attempt> [--prefix <prefix>]
```

`--assert-signing-iam` verifies the web service account's signing binding. The ship job reports the brand-readiness
health check and release tag to `#navigator`. Production opens with a notice after staging passes.

`ship-production` needs `ship-staging` and carries no status function in its `if:`, so a failed, cancelled, or skipped
staging run blocks it. It rolls `needs.ship-staging.outputs.tag` — exactly the tag staging served.

### Brand host changes wait for certificate issuance once

When a tag changes the brand host inventory, `ops ship` requests the shared Firm certificate for the new domain set
before the ordered release, so Google issues it while the release rolls. After the rollouts it waits for that
certificate to serve every host, then deletes the one it replaced, so brand readiness runs against serving certificates.
The wait is bounded at 45 minutes (`--certificate-timeout-minutes`), and a test pins both ship jobs' `timeout-minutes`
above that wait plus the roll. `hudson ops certificates pre-roll` does the same ahead of the release, and the ship then
finds the certificate serving. See [Changing shared certificate domains](dns.md#changing-shared-certificate-domains).

### Prereleases stay on staging

A tag is a prerelease when `navigator release check` reports `prerelease=true` for it — any semver prerelease, such as
`-rc.N` or `-hotfix.N`. `deploy.yml` marks such a Release as a prerelease, and `preflight` reads that flag back and also
treats any tag with a `-` suffix as one. A prerelease rolls to staging; `ship-production` skips, `hold-production` posts
that the tag was held at staging, and no production Deployment is recorded. A hotfix reaches production through
[`manual-roll.md`](manual-roll.md) once staging serves it.

### Reconcile staging on a published tag

To apply changes to the active staging deployment record or roll back its configuration, download the published digest
manifest for the selected tag and dispatch from `main` with `staging-only=true`:

```bash
gh workflow run release-deploy.yml --ref main -f tag=<tag> -f staging-only=true \
  -f image-digests="$(cat /tmp/navigator-image-digests.json)"
```

This runs the full staging reconciliation under the staging Workload Identity, including when production already serves
the tag. The production job stays skipped. `rollback=true` selects production recovery and cannot be combined with
`staging-only=true`.

### Stable releases need no approval

Every tag without a prerelease suffix rolls on to production as soon as staging's health checks pass. No person stands
between the two: neither deploy environment carries a required reviewer or a wait timer, and each admits only `main`.
That is desired state, not a hand setting — `navigator github setup neon-law/navigator` reconciles both environments and
removes a reviewer anyone adds in the settings UI. The default release dispatch promotes stable tags.

## The gate

`preflight` reports `proceed=true` only when both hold, and every other job needs it:

1. **This is the expected repository.** Set the repository variable `DEPLOY_EXPECTED_REPOSITORY` to its
   `owner/name`; the workflow compares it with `GITHUB_REPOSITORY`.
2. **The run is on `main`.** `GITHUB_REF` is `refs/heads/main`.

A manual dispatch is the rehearsal, re-roll, and rollback path. To disable automatic and manual rollout dispatches:

```bash
gh workflow disable release-deploy.yml --repo <owner>/<repository>
```

## Forgejo registries in the fleet bump

`navigator sync --bump <tag> --dry-run` reads archive and checksum availability in each Forgejo registry in the selected
fleet. A missing release holds the preview and shows the exact mirror command. The approved bump and the explicit mirror
command can publish missing archives through the matching Navigator site's stored Owner session.

The preview reads the selected canary's deployment and the authoritative Project heads. It shows the current release's
offline repository findings at each observed revision, live document findings, and parity for each enrolled mirror. The
preview ID covers the selected scope, exclusions, and observed readiness. Host discovery stays in memory. The signed
release proposal runs its own pinned gate before publication, and approved delivery verifies any enrolled mirror against
the exact deployed merge before requesting the final Archive Receipt.

See [Forgejo deployment][forgejo-publisher] for the publisher projection.

[forgejo-publisher]: forgejo-deployment.md#releases-come-from-forgejos-own-package-registry

## Fleet release report

Run `navigator release report --tag <tag>` for one Markdown table covering the Project checkouts in `~/Navigator`. Use
`--json` for the same report as structured data. Held, blocked, pending and unobserved rows make the command exit
nonzero.

The report reads the private release ledger and local checkout refs. It shows the observed review head, merge revision
and exact-revision deployment in separate columns. Live ownership and integration columns use the current signed-in
Navigator session. The Firm administrator's mirror evidence reports current Forgejo and GitHub heads where both
repositories are recorded. Live evidence that the session cannot read appears as unavailable. JSON includes the last
fetched local mirror comparison separately. Run the read-only report during a rollout or after it finishes.

## Empty repositories in the fleet bump

`navigator sync --bump` reports a Project whose repository has no tracked files on any branch as `needs scaffold resume`
instead of a generic hold, and the rest of the fleet keeps going. The row carries the reason (`no tracked files on any
branch`) and the one command that finishes the Project's scaffold — the command that also makes `navigator project gate`
pass, so the next bump lands it:

```bash
navigator project scaffold --resume <code>
```

The bump never resumes a scaffold on its own; a person runs the resume.

## Identities and settings

Each ship job uses its environment's configured service account for Workload Identity.

Providers accept tokens only from the expected repository and deployment environment on `main`.

Bind each account to the environment principal set with `roles/iam.workloadIdentityUser`. Do not reuse an unscoped
provider.

The account holds what the full `ops ship` uses:

- **`roles/container.clusterViewer`** and **`roles/container.developer`** on the deployment's project. The first
  covers `gcloud container clusters get-credentials`. The second covers `apply` on every kind the manifest renders,
  including the Namespace, plus the reads the rollout waits use. This is the same Kubernetes access a person running
  `ops ship` holds. It includes `container.secrets.get`, so the account can read every Kubernetes Secret value in the
  cluster. A namespaced Kubernetes `Role` would narrow that, and is not written yet.
- **`roles/artifactregistry.reader`** on the configured image repository, for the published-tag check on every image.
- **`roles/storage.objectViewer`** on the row's `NAVIGATOR_ASSETS_BUCKET`, for the public-asset check.
- **`roles/secretmanager.viewer`** on the project, for the enabled-version check. It reads metadata and no payload.
- **`roles/secretmanager.secretAccessor`** on the one `navigator-deployment-config-<row>` secret, for the published
  configuration. It holds coordinates and secret key names, never a credential value.
- **Custom role `navigatorSigningIamReader`** (`iam.serviceAccounts.getIamPolicy`) on the project, for
  `--assert-signing-iam`. It is bound at the project level because a deny policy blocks `setIamPolicy` on the web
  service account for everyone but its admin, so the resource-level binding cannot be written.
- **Custom role `navigatorArmorPolicyReader`** (`compute.securityPolicies.get`) on the project. `ops ship` reads each
  configured Cloud Armor policy and checks it against the row's egress inventory before it attaches the policy.
- **Custom role `navigatorCdnInvalidator`** (`compute.urlMaps.invalidateCache`) on a production row's project only.
  After the new pods serve, `ops ship` clears Cloud CDN so no visitor gets the previous release's stylesheet beside the
  new page. The staging host runs without CDN. For staging provisioning, pass `--staging` to `ops gcp setup` to omit the
  CDN grant. `ops ship` resolves the release tier from the registered public host.

It holds no KMS decrypt (`ops ship` reads SOPS key names, never values) and no `setIamPolicy`.

The GitHub token each job receives:

| Job | Permissions |
| --- | --- |
| `deploy.yml` `release-deploy` | `actions: write` |
| `preflight`, `hold-production`, `notify` | `contents: read` |
| `dedup`, `resolve-rollback` | `contents: read`, `deployments: read` |
| `ship-staging`, `ship-production` | `contents: read`, `id-token: write`, `deployments: write` |

Each protected environment holds its own deployment credentials and log sink.

- **`staging-deploy`** uses `STAGING_SHIP_WIF_PROVIDER`, `STAGING_SHIP_SERVICE_ACCOUNT`, `STAGING_DEPLOYMENT`, and
  `STAGING_SHIP_LOG_SINK`.
- **`production-deploy`** uses `PRODUCTION_SHIP_WIF_PROVIDER`, `PRODUCTION_SHIP_SERVICE_ACCOUNT`,
  `PRODUCTION_DEPLOYMENT`, and `PRODUCTION_SHIP_LOG_SINK`.

When the control planes admit only the Firm's fixed egress, both environments also hold `TAILNET_DEPLOY_CLIENT_ID` and
`TAILNET_DEPLOY_AUDIENCE`, and the repository variable `TAILNET_DEPLOY_ENABLED` is `true`. See [control-plane
access](app-access-boundary.md#control-plane-access).

At repository scope, set variable `DEPLOY_EXPECTED_REPOSITORY` and secrets `NAVIGATOR_IMAGE_REGISTRY`,
`NAVIGATOR_REGISTRY_HOST`, `NAVIGATOR_PUBLISHER_SERVICE_ACCOUNT`, and `NAVIGATOR_PUBLISHER_WIF_PROVIDER`.
`SLACK_WEBHOOK_URL` is the repository secret every workflow already posts through. `release-cut.yml` reads
`vars.RELEASE_APP_ID` and `secrets.RELEASE_APP_PRIVATE_KEY`.

An unset `DEPLOY_EXPECTED_REPOSITORY` or publisher secret is not a fork. Empty coordinates make `github.repository !=
''` true everywhere, so `deploy.yml` fails a publishable commit in `release-version` rather than running the KIND suite
and then skipping the tag.

## Serialization, duplicate runs, and idempotency

`release-deploy.yml` holds one fixed concurrency group (`release-deploy`, `cancel-in-progress: false`) across every run,
so two tags never roll onto the same clusters at once. `dedup` reads the last GitHub Deployment recorded for
`production`; when its `ref` equals the tag and its last status is `success`, every ship job skips.

## Last-known-good and rollback

The **last-known-good** tag is a GitHub Deployment against `production` whose latest status is `success` — the record
`ship-production` writes on every run, pass or fail. A rollback is a dispatch naming that tag:

```bash
gh release download <last-known-good> --repo <owner>/<repository> --pattern navigator-image-digests.json --dir /tmp
gh workflow run release-deploy.yml --repo <owner>/<repository> --ref main \
  -f tag=<last-known-good> -f rollback=true -f image-digests="$(cat /tmp/navigator-image-digests.json)"
```

`resolve-rollback` fails unless the tag appears among successful production deployments; the tag then rolls through
staging and production like any other. The release digest manifest supplies immutable references; Artifact Registry
retains the ten newest versions per image.

## Turning it on

1. **Provision a least-privilege ship identity per environment.** Create the row's record (`ops deployments init`, or
   `import` once from a private tree), then run setup with the row, repository, and GitHub Environment named explicitly.
   Nothing infers them:

   ```bash
   hudson ops deployments import <row> --deployments-dir <private-root>
   hudson ops gcp setup --project-id <project-id> \
     --ship-deployment <row> --ship-repository <owner>/<repository> --ship-environment <github-environment>
   ```

   Setup is idempotent: a re-run reads every policy and writes nothing that is already in place. For
   `navigator-release-ship` it grants the project roles `container.clusterViewer`, `container.developer`, and
   `secretmanager.viewer`, and the custom `navigatorSigningIamReader` and `navigatorArmorPolicyReader` roles, which it
   creates when absent; `artifactregistry.reader` on the image repository, the hub's when `--images-project-id` is set;
   `storage.objectViewer` on the assets bucket; and `secretmanager.secretAccessor` on
   `navigator-deployment-config-<row>` alone, creating that secret's shell when absent and adding no version. It creates
   the `navigator-release` pool and its `github` OIDC provider, and binds `iam.workloadIdentityUser` for the
   environment's principal set. In the cluster it applies `navigator-release-forgejo-runner-rbac`, a ClusterRole and a
   Role in `navigator-forgejo-runners` with their bindings, so the ship can apply the Forgejo runner controller's RBAC.
   Kubernetes refuses a Role that grants more than its writer holds, so this grant also holds every rule the runner
   controller hands out. It grants no KMS access and no `setIamPolicy`. The provider admits only:

   ```text
   assertion.repository == '<owner>/<repository>' && assertion.environment == '<github-environment>'
     && assertion.ref == 'refs/heads/main'
   ```

   Keep the ship identity out of broad deployment groups. It needs only the permissions listed above.

   Without the published configuration or the grant, `ops ship` fails with `secretmanager.versions.access`
   `PERMISSION_DENIED`. Secret Manager returns 403, not 404, for a secret the caller cannot read, so a secret that was
   never published fails the same way. The ship error names both commands above.

2. **Create `staging-deploy` and `production-deploy`** with `navigator github setup neon-law/navigator`,
   which limits each to the `main` branch with no reviewer, then add the secrets and variables above. Set the repository
   variable `DEPLOY_EXPECTED_REPOSITORY`. `*_SHIP_WIF_PROVIDER` is
   `projects/<number>/locations/global/workloadIdentityPools/navigator-release/providers/github`.
3. **Rehearse on staging.** Dispatch a published `-rc` tag by hand and verify that staging passes the health checks.
   Verify that production is held and that the run records no production Deployment.
4. **Provision the release App.** Register a private organization-owned GitHub App with the webhook disabled and
   repository permissions **Contents**, **Pull requests**, and **Workflows** set to **Read and write**. Install it only
   on the Navigator repository. In the repository's Actions settings, put the numeric App ID in the `RELEASE_APP_ID`
   variable and the App's PEM private key in the `RELEASE_APP_PRIVATE_KEY` secret.
